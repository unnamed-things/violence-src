//! Inline detours and the bookkeeping that keeps them removable.
//!
//! The detour engine itself is [`retour`]; what this module adds is a name on
//! every hook, an [`Address`]-based interface that matches how symbols are
//! resolved, and a registry that guarantees every hook is removed in the
//! reverse of the order it was installed.

use core::fmt;

use retour::RawDetour;

use crate::address::Address;

/// A hook that can be removed, whatever kind it is.
///
/// Implemented by [`Detour`] and by
/// [`VirtualHook`](crate::vtable::VirtualHook) so a [`HookRegistry`] can hold
/// both without caring which is which.
pub trait InstalledHook: Send {
    /// The name this hook was installed under, for logs.
    fn name(&self) -> &str;

    /// Where the hook was installed.
    fn address(&self) -> Address;

    /// Removes the hook. Calling this twice must be harmless.
    fn detach(&mut self) -> Result<(), HookError>;
}

/// An inline detour: the first instructions of a function are replaced with a
/// jump, and the displaced ones are relocated into a trampoline.
#[derive(Debug)]
pub struct Detour {
    name: String,
    target: Address,
    trampoline: Address,
    enabled: bool,
    /// Dropping this removes the detour, so it must outlive `trampoline`.
    raw: Option<RawDetour>,
}

impl Detour {
    /// Installs a detour on `target` and enables it.
    ///
    /// # Safety
    /// `target` must be the first byte of a real function, `detour` must be a
    /// function with a compatible signature and calling convention, and both
    /// must remain valid for the lifetime of the returned `Detour`.
    pub unsafe fn attach(
        name: impl Into<String>,
        target: Address,
        detour: Address,
    ) -> Result<Self, HookError> {
        let name = name.into();

        if target.is_null() || detour.is_null() {
            return Err(HookError::NullAddress { name });
        }

        // SAFETY: the caller guarantees both addresses are functions and that
        // the target's prologue may be relocated.
        let raw = unsafe { RawDetour::new(target.as_ptr(), detour.as_ptr()) }
            .map_err(|source| HookError::engine(&name, target, &source))?;

        // SAFETY: the detour was just constructed for this target, and the
        // engine has already verified the prologue can be relocated.
        unsafe { raw.enable() }.map_err(|source| HookError::engine(&name, target, &source))?;

        let trampoline = Address::from_ptr(raw.trampoline());

        Ok(Self { name, target, trampoline, enabled: true, raw: Some(raw) })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn target(&self) -> Address {
        self.target
    }

    /// The address to call to reach the original function.
    pub fn trampoline(&self) -> Address {
        self.trampoline
    }

    /// The trampoline as a callable function pointer.
    ///
    /// # Safety
    /// `F` must be a function pointer type whose signature and calling
    /// convention match the hooked function exactly. Getting this wrong
    /// corrupts the stack.
    ///
    /// # Panics
    /// If `F` is not pointer-sized, which means it is not a function pointer.
    pub unsafe fn original<F: Copy>(&self) -> F {
        assert_eq!(
            core::mem::size_of::<F>(),
            core::mem::size_of::<usize>(),
            "{}: original() needs a function pointer type",
            self.name
        );

        // SAFETY: `F` is pointer-sized per the assertion, and the caller
        // guarantees it describes the hooked function's signature.
        unsafe { core::mem::transmute_copy(&self.trampoline.get()) }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Turns the detour on or off without removing the trampoline.
    ///
    /// This is how a module that hooks something expensive stays installed but
    /// idle while it is switched off.
    ///
    /// # Safety
    /// No thread may be executing inside the detour or the displaced prologue.
    pub unsafe fn set_enabled(&mut self, enabled: bool) -> Result<(), HookError> {
        let Some(raw) = self.raw.as_ref() else {
            return Ok(());
        };

        if enabled == self.enabled {
            return Ok(());
        }

        // SAFETY: delegated to the caller's guarantee about running threads.
        let result = unsafe {
            if enabled {
                raw.enable()
            } else {
                raw.disable()
            }
        };

        result.map_err(|source| HookError::engine(&self.name, self.target, &source))?;
        self.enabled = enabled;
        Ok(())
    }
}

impl InstalledHook for Detour {
    fn name(&self) -> &str {
        &self.name
    }

    fn address(&self) -> Address {
        self.target
    }

    fn detach(&mut self) -> Result<(), HookError> {
        // Dropping the engine's detour is what actually restores the bytes.
        self.raw = None;
        self.enabled = false;
        Ok(())
    }
}

// SAFETY: a `Detour` owns its `RawDetour` and exposes mutation only through
// `&mut self`, so moving one between threads cannot race with itself. The
// hooked code being multi-threaded is the caller's concern either way.
unsafe impl Send for Detour {}

/// Every hook the client has installed, in installation order.
///
/// The registry exists so that shutdown is not a matter of remembering: it
/// detaches everything in reverse, which is the only order that is safe when
/// hooks were layered on top of one another.
#[derive(Default)]
pub struct HookRegistry {
    hooks: Vec<Box<dyn InstalledHook>>,
}

impl HookRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// Takes ownership of an installed hook.
    pub fn adopt(&mut self, hook: Box<dyn InstalledHook>) {
        self.hooks.push(hook);
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.hooks.iter().map(|hook| hook.name())
    }

    /// Detaches every hook, newest first, and reports any that refused.
    ///
    /// Errors are collected rather than returned early: one stubborn hook must
    /// not leave the rest installed.
    pub fn detach_all(&mut self) -> Vec<HookError> {
        let mut failures = Vec::new();

        while let Some(mut hook) = self.hooks.pop() {
            if let Err(error) = hook.detach() {
                failures.push(error);
            }
        }

        failures
    }
}

impl fmt::Debug for HookRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HookRegistry")
            .field("hooks", &self.names().collect::<Vec<_>>())
            .finish()
    }
}

impl Drop for HookRegistry {
    fn drop(&mut self) {
        self.detach_all();
    }
}

/// Why a hook could not be installed, toggled or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookError {
    /// The target or the detour resolved to nothing, usually meaning a symbol
    /// is missing from the profile for this game version.
    NullAddress { name: String },
    /// The detour engine refused, typically because the prologue could not be
    /// relocated or the target is already hooked by something else.
    Engine { name: String, target: Address, reason: String },
}

impl HookError {
    fn engine(name: &str, target: Address, source: &dyn fmt::Display) -> Self {
        Self::Engine { name: name.to_owned(), target, reason: source.to_string() }
    }

    /// The hook's name, whatever went wrong.
    pub fn hook_name(&self) -> &str {
        match self {
            Self::NullAddress { name } | Self::Engine { name, .. } => name,
        }
    }
}

impl fmt::Display for HookError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NullAddress { name } => {
                write!(formatter, "{name}: target or detour address is null")
            }
            Self::Engine { name, target, reason } => {
                write!(formatter, "{name}: could not hook {target}: {reason}")
            }
        }
    }
}

impl std::error::Error for HookError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Long enough that its prologue can hold a relative jump, and opaque
    /// enough that the optimiser cannot fold calls to it away.
    #[inline(never)]
    extern "C" fn original_sum(left: i32, right: i32) -> i32 {
        let left = core::hint::black_box(left);
        let right = core::hint::black_box(right);
        core::hint::black_box(left.wrapping_add(right))
    }

    /// A second target, because hooking is global to the process and cargo
    /// runs tests in parallel: two tests sharing one target would race over
    /// its first five bytes.
    #[inline(never)]
    extern "C" fn other_sum(left: i32, right: i32) -> i32 {
        let left = core::hint::black_box(left);
        let right = core::hint::black_box(right);
        core::hint::black_box(left.wrapping_add(right))
    }

    #[inline(never)]
    extern "C" fn replacement_sum(_left: i32, _right: i32) -> i32 {
        core::hint::black_box(-1)
    }

    type SumFn = extern "C" fn(i32, i32) -> i32;

    fn address_of(function: SumFn) -> Address {
        Address::new(function as usize)
    }

    #[test]
    fn a_detour_redirects_calls_and_restores_them_on_drop() {
        let target: SumFn = core::hint::black_box(original_sum);
        assert_eq!(target(2, 3), 5);

        // SAFETY: both functions are live, have the same signature and use the
        // same calling convention.
        let mut detour = unsafe {
            Detour::attach("original_sum", address_of(original_sum), address_of(replacement_sum))
        }
        .expect("a local function is hookable");

        assert_eq!(target(2, 3), -1, "the detour should be taking the call");

        // SAFETY: the trampoline has the signature the target was declared with.
        let original: SumFn = unsafe { detour.original() };
        assert_eq!(original(2, 3), 5, "the trampoline should reach the original");

        detour.detach().unwrap();
        assert_eq!(target(2, 3), 5, "detaching should restore the original");
    }

    #[test]
    fn toggling_a_detour_leaves_it_installed() {
        let target: SumFn = core::hint::black_box(other_sum);
        assert_eq!(target(2, 3), 5);

        // SAFETY: as above.
        let mut detour = unsafe {
            Detour::attach("toggle", address_of(other_sum), address_of(replacement_sum))
        }
        .unwrap();

        // SAFETY: no other thread is running this test's functions.
        unsafe { detour.set_enabled(false) }.unwrap();
        assert!(!detour.is_enabled());
        assert_eq!(target(2, 3), 5);

        // SAFETY: as above.
        unsafe { detour.set_enabled(true) }.unwrap();
        assert_eq!(target(2, 3), -1);
    }

    #[test]
    fn null_addresses_are_rejected_before_the_engine_sees_them() {
        // SAFETY: nothing is hooked when an address is null.
        let error = unsafe { Detour::attach("null", Address::NULL, Address::new(1)) }.unwrap_err();

        assert!(matches!(error, HookError::NullAddress { .. }));
        assert_eq!(error.hook_name(), "null");
    }

    #[test]
    fn the_registry_detaches_in_reverse_order() {
        #[derive(Debug)]
        struct Recorder {
            name: String,
            order: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        }

        impl InstalledHook for Recorder {
            fn name(&self) -> &str {
                &self.name
            }

            fn address(&self) -> Address {
                Address::NULL
            }

            fn detach(&mut self) -> Result<(), HookError> {
                self.order.lock().unwrap().push(self.name.clone());
                Ok(())
            }
        }

        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut registry = HookRegistry::new();

        for name in ["first", "second", "third"] {
            registry
                .adopt(Box::new(Recorder { name: name.to_owned(), order: std::sync::Arc::clone(&order) }));
        }
        assert_eq!(registry.len(), 3);

        assert!(registry.detach_all().is_empty());
        assert!(registry.is_empty());
        assert_eq!(*order.lock().unwrap(), ["third", "second", "first"]);
    }
}
