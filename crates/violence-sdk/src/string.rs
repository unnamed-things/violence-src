//! Building an MSVC `std::string` to hand to the game.
//!
//! Bedrock's own functions take `std::string const&` in several places the
//! client wants to call — chat being the first. There is no way to construct
//! one except to lay the bytes out exactly as the Microsoft STL does, because
//! the callee will read the fields directly and will call `c_str()` on it.
//!
//! The layout is not assumed. It is what `GuiData::displayClientMessage`
//! itself builds in its prologue on 1.21.50: three 32-byte locals, each
//! zeroed and given `_Myres = 0xf`. That is:
//!
//! ```text
//!   +0x00  union { char _Buf[16]; char* _Ptr; }
//!   +0x10  size_t _Mysize      // length, excluding the terminator
//!   +0x18  size_t _Myres       // capacity, excluding the terminator
//! ```
//!
//! A string of fifteen characters or fewer lives in `_Buf` and involves no
//! allocator at all, which is the case worth preferring. Longer strings need a
//! buffer, and this type owns it: the memory is Rust's, freed on drop.
//!
//! That is sound for a `const&` parameter, which is borrowed by definition —
//! and only for that. Handing one of these to a function that takes a
//! `std::string` **by value** or that moves out of it would leave the game
//! freeing a pointer its allocator never handed out, so don't.

use core::ffi::c_void;
use core::fmt;

/// Characters that fit without an allocation: `_BUF_SIZE - 1` in the STL.
const INLINE_CAPACITY: usize = 15;

/// Alignment `operator new` guarantees, which is what the STL would have used.
const HEAP_ALIGN: usize = 16;

/// The STL's `_Bx`: sixteen bytes that are either the characters or a pointer
/// to them.
///
/// A union rather than a byte array because that is what it is, and because
/// reading a pointer out of an array of bytes is a misaligned read the compiler
/// is right to complain about — the real thing is eight-aligned.
#[repr(C)]
union Storage {
    inline: [u8; 16],
    pointer: *mut u8,
}

/// An owned `std::string` in the game's layout.
///
/// Pass [`GameString::as_ptr`] wherever a `std::string const&` is wanted; the
/// reference the ABI expects is just the address of these 32 bytes.
#[repr(C)]
pub struct GameString {
    /// `_Buf` when short, `_Ptr` when not. Which one is told by `capacity`.
    storage: Storage,
    length: usize,
    capacity: usize,
}

impl GameString {
    /// Builds a string holding `text`.
    ///
    /// # Panics
    ///
    /// If a long string's buffer cannot be allocated, which is the same
    /// condition under which any other allocation in the process aborts.
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();

        if bytes.len() <= INLINE_CAPACITY {
            let mut inline = [0_u8; 16];
            inline[..bytes.len()].copy_from_slice(bytes);
            // The remaining bytes are already zero, so the terminator is there.
            return Self {
                storage: Storage { inline },
                length: bytes.len(),
                capacity: INLINE_CAPACITY,
            };
        }

        let buffer = Self::allocate(bytes.len());

        // SAFETY: `buffer` is a fresh allocation of `len + 1` bytes, and the
        // two writes together cover exactly that range.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
            buffer.add(bytes.len()).write(0);
        }

        Self { storage: Storage { pointer: buffer }, length: bytes.len(), capacity: bytes.len() }
    }

    /// The address to pass where a `std::string const&` is expected.
    pub fn as_ptr(&self) -> *const c_void {
        core::ptr::from_ref(self).cast()
    }

    /// How many characters the string holds.
    pub const fn len(&self) -> usize {
        self.length
    }

    pub const fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Whether the characters sit in the inline buffer.
    ///
    /// Worth checking in a test: the inline case touches no allocator, so it
    /// is the one that cannot go wrong.
    pub const fn is_inline(&self) -> bool {
        self.capacity <= INLINE_CAPACITY
    }

    /// The characters, read back out through the same fields the game reads.
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: both branches describe memory this type wrote and owns, of
        // at least `length` bytes.
        unsafe { core::slice::from_raw_parts(self.data(), self.length) }
    }

    /// Where the characters are, whichever of the two places that is.
    fn data(&self) -> *const u8 {
        // SAFETY: `capacity` says which arm holds the characters, which is the
        // same thing the STL's own accessors ask, and `new` — the only thing
        // that ever writes either arm — sets the two together.
        unsafe {
            if self.is_inline() {
                self.storage.inline.as_ptr()
            } else {
                self.storage.pointer
            }
        }
    }

    fn layout(capacity: usize) -> core::alloc::Layout {
        core::alloc::Layout::from_size_align(capacity + 1, HEAP_ALIGN)
            .expect("a string length plus one byte is a valid layout")
    }

    fn allocate(capacity: usize) -> *mut u8 {
        let layout = Self::layout(capacity);

        // SAFETY: the layout has a non-zero size, since capacity + 1 >= 1.
        let buffer = unsafe { std::alloc::alloc(layout) };
        if buffer.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        buffer
    }
}

impl Drop for GameString {
    fn drop(&mut self) {
        if self.is_inline() {
            return;
        }

        // SAFETY: the pointer came from `allocate` with this very capacity,
        // and nothing else can free it — the game only ever borrowed it.
        unsafe {
            std::alloc::dealloc(self.data().cast_mut(), Self::layout(self.capacity));
        }
    }
}

impl fmt::Debug for GameString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GameString")
            .field("text", &String::from_utf8_lossy(self.as_bytes()))
            .field("inline", &self.is_inline())
            .finish()
    }
}

// SAFETY: the type owns its buffer outright and shares nothing, so moving one
// between threads is no different from moving a `String`.
unsafe impl Send for GameString {}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the game reads, read the same way: fields at fixed offsets.
    fn fields(string: &GameString) -> (usize, usize) {
        let raw = string.as_ptr().cast::<usize>();
        // SAFETY: the layout this type promises puts both fields in range.
        unsafe { (raw.add(2).read(), raw.add(3).read()) }
    }

    #[test]
    fn the_layout_is_the_one_the_game_builds() {
        assert_eq!(core::mem::size_of::<GameString>(), 32);
        assert_eq!(core::mem::align_of::<GameString>(), core::mem::align_of::<usize>());
    }

    #[test]
    fn a_short_string_stays_inline_with_the_capacity_the_stl_uses() {
        let string = GameString::new("hello");

        assert!(string.is_inline());
        assert_eq!(string.as_bytes(), b"hello");
        assert_eq!(fields(&string), (5, INLINE_CAPACITY));
    }

    #[test]
    fn fifteen_characters_is_the_last_inline_length() {
        let inline = GameString::new("123456789012345");
        let heap = GameString::new("1234567890123456");

        assert!(inline.is_inline(), "fifteen fits in _Buf[16] alongside the terminator");
        assert!(!heap.is_inline(), "sixteen does not");
    }

    #[test]
    fn a_long_string_reads_back_and_reports_its_own_length_as_capacity() {
        let text = "a message far longer than the inline buffer holds";
        let string = GameString::new(text);

        assert!(!string.is_inline());
        assert_eq!(string.as_bytes(), text.as_bytes());
        assert_eq!(fields(&string), (text.len(), text.len()));
    }

    #[test]
    fn both_kinds_are_terminated_because_the_game_calls_c_str() {
        for text in ["short", "a string that needs a heap buffer to hold it"] {
            let string = GameString::new(text);
            // SAFETY: one byte past the characters is inside both the inline
            // buffer and the allocation, and holds the terminator.
            let terminator = unsafe { string.data().add(string.len()).read() };
            assert_eq!(terminator, 0, "{text:?} was not terminated");
        }
    }

    #[test]
    fn an_empty_string_is_valid() {
        let string = GameString::new("");

        assert!(string.is_empty());
        assert!(string.is_inline());
        assert_eq!(fields(&string), (0, INLINE_CAPACITY));
    }

    #[test]
    fn multibyte_text_is_passed_through_as_bytes() {
        // The game's chat is UTF-8, so nothing needs converting — but the
        // length is in bytes, not characters, and getting that wrong would
        // truncate every non-Latin message.
        let string = GameString::new("привет");

        assert_eq!(string.len(), 12);
        assert_eq!(string.as_bytes(), "привет".as_bytes());
    }
}
