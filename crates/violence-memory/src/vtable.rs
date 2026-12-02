//! Virtual-table hooking.
//!
//! Swapping a vtable entry is cheaper and less invasive than an inline detour:
//! nothing in `.text` changes, so nothing has to be relocated and no other
//! hook on the same function can be disturbed. It only works for virtual
//! calls, which in Bedrock covers most of what a client wants —
//! `Actor::normalTick`, `GameMode::attack`, `Packet::handle` and friends.

use core::fmt;

use crate::address::Address;
use crate::hook::{HookError, InstalledHook};
use crate::protection::{ProtectionError, ProtectionGuard};

/// A pointer to an array of function pointers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualTable {
    address: Address,
}

impl VirtualTable {
    /// Treats `address` as the table itself.
    pub const fn at(address: Address) -> Self {
        Self { address }
    }

    /// Reads the table pointer out of an object.
    ///
    /// # Safety
    /// `instance` must point at a live polymorphic object whose first field is
    /// its vtable pointer, which is the layout MSVC uses for single
    /// inheritance and for the primary base of multiple inheritance.
    pub unsafe fn of(instance: Address) -> Self {
        // SAFETY: the caller guarantees a readable object with a leading vptr.
        Self::at(unsafe { instance.deref() })
    }

    pub const fn address(&self) -> Address {
        self.address
    }

    pub const fn is_null(&self) -> bool {
        self.address.is_null()
    }

    /// The address of the slot holding entry `index`.
    pub const fn slot(&self, index: usize) -> Address {
        self.address.field(index * core::mem::size_of::<usize>())
    }

    /// The function currently in entry `index`.
    ///
    /// # Safety
    /// The table must have more than `index` entries.
    pub unsafe fn entry(&self, index: usize) -> Address {
        // SAFETY: the caller guarantees the index is within the table.
        unsafe { self.slot(index).deref() }
    }
}

impl fmt::Display for VirtualTable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "vtable at {}", self.address)
    }
}

/// A replaced vtable entry, restored when dropped.
#[derive(Debug)]
pub struct VirtualHook {
    name: String,
    table: VirtualTable,
    index: usize,
    original: Address,
    installed: bool,
}

impl VirtualHook {
    /// Replaces entry `index` with `detour`.
    ///
    /// # Safety
    /// The table must have more than `index` entries, `detour` must have the
    /// same signature and calling convention as the entry it replaces, and the
    /// table must not be shared with code that will outlive this hook.
    pub unsafe fn install(
        name: impl Into<String>,
        table: VirtualTable,
        index: usize,
        detour: Address,
    ) -> Result<Self, HookError> {
        let name = name.into();

        if table.is_null() || detour.is_null() {
            return Err(HookError::NullAddress { name });
        }

        let slot = table.slot(index);

        // SAFETY: the caller guarantees the slot is inside the table. Tables
        // live in `.rdata`, so the write needs the protection lifted first.
        let original = unsafe {
            let guard = ProtectionGuard::data(slot, core::mem::size_of::<usize>())
                .map_err(|error| HookError::Engine {
                    name: name.clone(),
                    target: slot,
                    reason: error.to_string(),
                })?;

            let original = slot.deref();
            slot.write(detour);
            drop(guard);
            original
        };

        Ok(Self { name, table, index, original, installed: true })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn table(&self) -> VirtualTable {
        self.table
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// The function that was in the slot before the hook.
    pub fn original(&self) -> Address {
        self.original
    }

    /// The displaced function as a callable pointer.
    ///
    /// # Safety
    /// `F` must be a function pointer type matching the entry's signature,
    /// including the implicit `this` parameter that every virtual method has.
    ///
    /// # Panics
    /// If `F` is not pointer-sized, which means it is not a function pointer.
    pub unsafe fn original_as<F: Copy>(&self) -> F {
        assert_eq!(
            core::mem::size_of::<F>(),
            core::mem::size_of::<usize>(),
            "{}: original_as() needs a function pointer type",
            self.name
        );

        // SAFETY: `F` is pointer-sized per the assertion, and the caller
        // guarantees it describes the original entry's signature.
        unsafe { core::mem::transmute_copy(&self.original.get()) }
    }

    pub fn is_installed(&self) -> bool {
        self.installed
    }

    /// Puts the original entry back. Doing this twice is harmless.
    pub fn revert(&mut self) -> Result<(), ProtectionError> {
        if !self.installed {
            return Ok(());
        }

        let slot = self.table.slot(self.index);

        // SAFETY: writing back the pointer that was read from this same slot
        // when the hook was installed.
        unsafe {
            let guard = ProtectionGuard::data(slot, core::mem::size_of::<usize>())?;
            slot.write(self.original);
            drop(guard);
        }

        self.installed = false;
        Ok(())
    }
}

impl InstalledHook for VirtualHook {
    fn name(&self) -> &str {
        &self.name
    }

    fn address(&self) -> Address {
        self.table.slot(self.index)
    }

    fn detach(&mut self) -> Result<(), HookError> {
        self.revert().map_err(|error| HookError::Engine {
            name: self.name.clone(),
            target: self.address(),
            reason: error.to_string(),
        })
    }
}

impl Drop for VirtualHook {
    fn drop(&mut self) {
        // Nothing useful can be done from a destructor if this fails.
        let _ = self.revert();
    }
}

// SAFETY: a `VirtualHook` owns nothing but plain addresses and mutates only
// through `&mut self`.
unsafe impl Send for VirtualHook {}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn first() -> i32 {
        1
    }

    extern "C" fn second() -> i32 {
        2
    }

    extern "C" fn replacement() -> i32 {
        99
    }

    type Entry = extern "C" fn() -> i32;

    /// A stand-in for an object with a vtable: `[vptr]` followed by nothing.
    struct FakeObject {
        /// Read through raw memory rather than by name, which is the whole
        /// point of the test.
        #[allow(dead_code)]
        vptr: *const [usize; 2],
    }

    fn table_of(entries: &[usize; 2]) -> VirtualTable {
        VirtualTable::at(Address::from_ptr(entries.as_ptr()))
    }

    #[test]
    fn entries_are_read_by_index() {
        let entries = [first as *const () as usize, second as *const () as usize];
        let table = table_of(&entries);

        // SAFETY: the table has two entries and both indices are in range.
        unsafe {
            assert_eq!(table.entry(0), Address::new(first as *const () as usize));
            assert_eq!(table.entry(1), Address::new(second as *const () as usize));
        }
    }

    #[test]
    fn a_table_can_be_found_through_an_object() {
        let entries = [first as *const () as usize, second as *const () as usize];
        let object = FakeObject { vptr: &raw const entries };
        let address = Address::from_ptr(&raw const object);

        // SAFETY: `object` starts with a pointer to `entries`, matching the
        // layout the method documents.
        let table = unsafe { VirtualTable::of(address) };
        assert_eq!(table.address(), Address::from_ptr(entries.as_ptr()));
    }

    #[test]
    fn installing_swaps_the_entry_and_reverting_puts_it_back() {
        let mut entries = [first as *const () as usize, second as *const () as usize];
        let table = VirtualTable::at(Address::from_ptr(&raw mut entries));

        // SAFETY: index 1 is in range and `replacement` has the same signature
        // as the entry it replaces.
        let mut hook = unsafe {
            VirtualHook::install("second", table, 1, Address::new(replacement as *const () as usize))
        }
        .unwrap();

        assert_eq!(entries[1], replacement as *const () as usize);

        // SAFETY: the original entry has this signature.
        let original: Entry = unsafe { hook.original_as() };
        assert_eq!(original(), 2);

        hook.revert().unwrap();
        assert_eq!(entries[1], second as *const () as usize);
        assert!(!hook.is_installed());
    }

    #[test]
    fn dropping_a_hook_reverts_it() {
        let mut entries = [first as *const () as usize, second as *const () as usize];
        let table = VirtualTable::at(Address::from_ptr(&raw mut entries));

        // SAFETY: as above.
        drop(unsafe { VirtualHook::install("drop", table, 0, Address::new(replacement as *const () as usize)) });

        assert_eq!(entries[0], first as *const () as usize);
    }

    #[test]
    fn a_null_table_is_rejected() {
        let error = unsafe {
            VirtualHook::install("null", VirtualTable::at(Address::NULL), 0, Address::new(1))
        }
        .unwrap_err();

        assert!(matches!(error, HookError::NullAddress { .. }));
    }
}
