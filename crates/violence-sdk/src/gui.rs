//! The game's on-screen state, and the chat log it owns.
//!
//! `GuiData` is where the client's first *visible* output goes. Reaching it is
//! a three-deep walk from the player, so this type also exposes the two
//! numbers at the far end of that walk — screen size and GUI scale — because
//! values a person recognises are the cheapest proof the walk is right.
//! [`GuiData::looks_plausible`] is that check, and it is worth running before
//! anything is *called* through the same pointer.

use core::ffi::c_void;
use core::fmt;

use violence_core::math::Vec2;
use violence_memory::{read_value, Address};
use violence_symbols::catalogue::{field, func};
use violence_symbols::SymbolTable;

/// `void GuiData::displayClientMessage(std::string const&, MessageParams*, bool)`
///
/// Four arguments, all in registers, which is what makes this callable from
/// Rust without a hand-written thunk. The shape was established twice over:
/// the prologue on 1.21.50 does `movzx edi, r9b` and keeps `r8`, and the
/// game's own caller sets up `lea rdx, [local]` / `lea r8, [local]` /
/// `xor r9d, r9d` — and independently, a shipping client declares exactly this
/// for every build from 1.21.20 onwards.
type DisplayClientMessage =
    unsafe extern "system" fn(*mut c_void, *const c_void, *mut c_void, u8) -> ();

/// Scratch the chat function is handed as its third argument.
///
/// Forty bytes, and what is inside them is not known — only that a zeroed
/// block works, which is what a shipping client passes and what the game
/// accepts. `u64` rather than `u8` so the block is eight-byte aligned, since
/// whatever the real struct is will not be alignment-1.
///
/// Deliberately dropped without inspection afterwards. If the callee writes
/// anything owning in here, that leaks forty bytes' worth per message; the
/// alternative is to pretend to know a layout nobody has established.
#[repr(C)]
#[derive(Debug, Default)]
struct MessageParams([u64; 5]);

/// Smallest and largest screen dimension worth believing, in pixels.
const PLAUSIBLE_PIXELS: core::ops::RangeInclusive<f32> = 100.0..=16384.0;

/// Range of GUI scales the game itself offers, generously bounded.
const PLAUSIBLE_SCALE: core::ops::RangeInclusive<f32> = 0.5..=16.0;

/// Whether a screen size and GUI scale look like a real window's.
///
/// Deliberately wide. The point is not to validate the numbers but to catch a
/// wrong offset, which yields pointers, zeroes or nonsense rather than
/// something within an order of magnitude of a screen. NaN and infinity fall
/// out for free: every comparison against them is false.
fn is_plausible_screen(size: Vec2, scale: f32) -> bool {
    PLAUSIBLE_PIXELS.contains(&size.x)
        && PLAUSIBLE_PIXELS.contains(&size.y)
        && PLAUSIBLE_SCALE.contains(&scale)
}

/// Why a message did not reach the chat log.
///
/// Distinguishing these matters: two of them are the client's own fault and
/// one is simply the game not being ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatError {
    /// There is no `GuiData` — no world loaded, most likely.
    NotAvailable,
    /// `GuiData::displayClientMessage` did not resolve for this build.
    Unsupported,
    /// The game discards an empty message, so it is not worth a call.
    Empty,
}

impl fmt::Display for ChatError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self {
            Self::NotAvailable => "no GuiData yet",
            Self::Unsupported => "GuiData::displayClientMessage did not resolve for this build",
            Self::Empty => "the message is empty",
        };
        formatter.write_str(reason)
    }
}

impl core::error::Error for ChatError {}

/// A borrowed view over the game's GUI state.
#[derive(Debug, Clone, Copy)]
pub struct GuiData<'a> {
    address: Address,
    symbols: &'a SymbolTable,
}

impl<'a> GuiData<'a> {
    /// Wraps an address. The caller is asserting it points at a live `GuiData`.
    pub fn new(address: Address, symbols: &'a SymbolTable) -> Self {
        Self { address, symbols }
    }

    pub fn address(self) -> Address {
        self.address
    }

    pub fn is_null(self) -> bool {
        self.address.is_null()
    }

    /// The window size in pixels.
    pub fn screen_size(self) -> Option<Vec2> {
        self.read_field(field::GUI_DATA_SCREEN_SIZE)
    }

    /// The GUI scale the user has chosen.
    pub fn gui_scale(self) -> Option<f32> {
        self.read_field(field::GUI_DATA_GUI_SCALE)
    }

    /// Whether the numbers here could belong to a real window.
    ///
    /// A wrong offset chain lands on arbitrary memory, and arbitrary memory
    /// read as two floats and a scale is overwhelmingly unlikely to look like
    /// a screen. So this failing means the chain is wrong; this passing does
    /// not prove it right, but it is the check available without calling
    /// anything.
    pub fn looks_plausible(self) -> bool {
        match (self.screen_size(), self.gui_scale()) {
            (Some(size), Some(scale)) => is_plausible_screen(size, scale),
            _ => false,
        }
    }

    /// Appends a message to the local chat log.
    ///
    /// Local only: the server is not told, and nobody else sees it. Section
    /// signs work, so `§c` colours the rest of the line.
    ///
    /// # Safety
    ///
    /// The address must be a live `GuiData`, and this must run on the game's
    /// own thread — the chat log is a `std::vector` the game mutates without
    /// locking, so appending from anywhere else is a data race. In practice
    /// that means calling this from inside a hook.
    pub unsafe fn display_client_message(self, text: &str) -> Result<(), ChatError> {
        if text.is_empty() {
            return Err(ChatError::Empty);
        }
        if self.is_null() {
            return Err(ChatError::NotAvailable);
        }

        let address =
            self.symbols.function(func::GUI_DATA_DISPLAY_CLIENT_MESSAGE).ok_or(ChatError::Unsupported)?;

        // SAFETY: the symbol resolved to a function start in the game image,
        // and the type above describes its four register arguments.
        let display: DisplayClientMessage = unsafe { core::mem::transmute(address.get()) };

        let message = crate::string::GameString::new(text);
        let mut params = MessageParams::default();

        // SAFETY: `this` is a live `GuiData` and the thread is the game's own,
        // both per this method's contract. `message` is a well-formed
        // `std::string` that outlives the call, and `params` is forty writable
        // aligned bytes.
        unsafe {
            display(
                self.address.get() as *mut c_void,
                message.as_ptr(),
                core::ptr::from_mut(&mut params).cast(),
                // A shipping client passes true here for every build from
                // 1.21.20 on. The game's own call site passes false together
                // with a filled-in params block, which fits the flag meaning
                // "plain message, ignore the params" — but only the true path
                // is known to work with a zeroed block, so that is the one
                // taken.
                1,
            );
        }

        Ok(())
    }

    /// Reads a `T` at the offset a field symbol resolved to.
    ///
    /// Page-guarded, unlike the equivalent on [`Actor`](crate::Actor): the
    /// address got here through two offsets that came from another project's
    /// table rather than from this binary, so a wrong one is a live
    /// possibility and must produce `None` rather than a crash.
    fn read_field<T: Copy>(self, symbol: violence_symbols::FieldSymbol) -> Option<T> {
        if self.address.is_null() {
            return None;
        }

        let offset = self.symbols.field(symbol)?;
        read_value::<T>(self.address.field(offset))
    }
}

#[cfg(test)]
mod tests {
    use violence_core::version::Version;

    use super::*;

    fn symbols() -> SymbolTable {
        SymbolTable::empty(Version::release(1, 21, 50))
    }

    #[test]
    fn the_scratch_block_is_the_size_the_game_expects() {
        assert_eq!(core::mem::size_of::<MessageParams>(), 0x28);
        assert_eq!(core::mem::size_of_val(&MessageParams::default().0), 0x28);
    }

    #[test]
    fn a_null_gui_data_reads_nothing_and_is_not_plausible() {
        let symbols = symbols();
        let gui = GuiData::new(Address::NULL, &symbols);

        assert!(gui.is_null());
        assert!(gui.screen_size().is_none());
        assert!(gui.gui_scale().is_none());
        assert!(!gui.looks_plausible());
    }

    #[test]
    fn an_empty_message_is_refused_before_anything_is_dereferenced() {
        let symbols = symbols();
        // A deliberately nonsensical address: the empty check must come first,
        // so this must not be touched.
        let gui = GuiData::new(Address::new(0x1), &symbols);

        // SAFETY: nothing is dereferenced on either of these paths.
        assert_eq!(unsafe { gui.display_client_message("") }, Err(ChatError::Empty));
    }

    #[test]
    fn a_null_gui_data_is_refused_before_the_symbol_is_looked_up() {
        let symbols = symbols();
        let gui = GuiData::new(Address::NULL, &symbols);

        // SAFETY: the address is null, so no call is made.
        assert_eq!(unsafe { gui.display_client_message("hello") }, Err(ChatError::NotAvailable));
    }

    #[test]
    fn without_the_symbol_the_message_is_refused_rather_than_jumped_to() {
        let symbols = symbols();
        let mut storage = [0_u8; 256];
        let gui = GuiData::new(Address::from_ptr(&raw mut storage), &symbols);

        // SAFETY: with no profile the function does not resolve, so the call
        // is not attempted and the storage above is never used as a `GuiData`.
        assert_eq!(unsafe { gui.display_client_message("hello") }, Err(ChatError::Unsupported));
    }

    #[test]
    fn every_refusal_says_why() {
        for error in [ChatError::NotAvailable, ChatError::Unsupported, ChatError::Empty] {
            assert!(!error.to_string().is_empty());
        }
    }

    #[test]
    fn a_real_screen_is_accepted() {
        assert!(is_plausible_screen(Vec2::new(1920.0, 1080.0), 3.0));
        assert!(is_plausible_screen(Vec2::new(2560.0, 1440.0), 1.0));
    }

    #[test]
    fn what_a_wrong_offset_yields_is_rejected() {
        // Zeroed memory, a pointer read as floats, and the results of reading
        // past the end of an object.
        assert!(!is_plausible_screen(Vec2::new(0.0, 0.0), 0.0));
        assert!(!is_plausible_screen(Vec2::new(1.9e19, 3.4e-8), 1.0));
        assert!(!is_plausible_screen(Vec2::new(f32::NAN, 1080.0), 1.0));
        assert!(!is_plausible_screen(Vec2::new(1920.0, 1080.0), 0.0));
        assert!(!is_plausible_screen(Vec2::new(1920.0, 1080.0), f32::INFINITY));
    }
}
