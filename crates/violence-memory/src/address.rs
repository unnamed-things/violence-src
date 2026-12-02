//! Addresses, kept distinct in the type system.
//!
//! Mixing up a file-relative offset and a runtime pointer is the classic way
//! to corrupt a game process, so the two are separate types here: [`Rva`] is
//! what a symbol database stores, [`Address`] is what actually exists in this
//! process, and only an [`Image`](crate::image::Image) can turn one into the
//! other.

use core::fmt;
use core::ops::{Add, Sub};

/// An offset from the start of a loaded image.
///
/// This is what gets written to a symbol profile: it survives ASLR, so the
/// same number is meaningful across runs and across machines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Rva(u32);

impl Rva {
    pub const ZERO: Self = Self(0);

    pub const fn new(offset: u32) -> Self {
        Self(offset)
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    pub const fn is_null(self) -> bool {
        self.0 == 0
    }

    /// Shifts by a signed delta, saturating at the ends of the address space.
    #[must_use]
    pub const fn shifted(self, delta: i32) -> Self {
        Self(self.0.saturating_add_signed(delta))
    }
}

impl fmt::Display for Rva {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "+{:#x}", self.0)
    }
}

impl Add<u32> for Rva {
    type Output = Self;

    fn add(self, offset: u32) -> Self {
        Self(self.0.saturating_add(offset))
    }
}

/// A live virtual address in this process.
///
/// Deliberately not a raw pointer: an `Address` may legitimately point at
/// nothing yet, and arithmetic on it should not be undefined behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Address(usize);

impl Address {
    pub const NULL: Self = Self(0);

    pub const fn new(value: usize) -> Self {
        Self(value)
    }

    /// Wraps a pointer. The result is only as valid as the pointer was.
    pub fn from_ptr<T>(pointer: *const T) -> Self {
        Self(pointer as usize)
    }

    pub const fn get(self) -> usize {
        self.0
    }

    pub const fn is_null(self) -> bool {
        self.0 == 0
    }

    pub const fn as_ptr<T>(self) -> *const T {
        self.0 as *const T
    }

    pub const fn as_mut_ptr<T>(self) -> *mut T {
        self.0 as *mut T
    }

    /// Shifts by a signed byte delta.
    #[must_use]
    pub const fn offset(self, delta: isize) -> Self {
        Self(self.0.wrapping_add_signed(delta))
    }

    /// The address of a field `offset` bytes into the object living here.
    #[must_use]
    pub const fn field(self, offset: usize) -> Self {
        Self(self.0.wrapping_add(offset))
    }

    /// Reads a `T` from this address.
    ///
    /// # Safety
    /// The address must be readable, aligned for `T`, and hold a valid `T`
    /// that nothing else is mutating for the duration of the read.
    pub unsafe fn read<T: Copy>(self) -> T {
        unsafe { self.as_ptr::<T>().read_unaligned() }
    }

    /// Writes a `T` to this address.
    ///
    /// # Safety
    /// The address must be writable for `size_of::<T>()` bytes, and nothing
    /// else may be reading the location concurrently.
    pub unsafe fn write<T: Copy>(self, value: T) {
        unsafe { self.as_mut_ptr::<T>().write_unaligned(value) };
    }

    /// Follows this address as a pointer to a pointer.
    ///
    /// Returns [`Address::NULL`] when this address is itself null, so chains
    /// of `deref` can be written without a null check at every step.
    ///
    /// # Safety
    /// If non-null, this address must point at a readable pointer-sized slot.
    #[must_use]
    pub unsafe fn deref(self) -> Self {
        if self.is_null() {
            return Self::NULL;
        }
        unsafe { self.read::<Self>() }
    }

    /// Resolves the target of a 32-bit relative displacement.
    ///
    /// `instruction_length` is the distance from this address to the end of
    /// the instruction, which is where x86 measures the displacement from.
    ///
    /// # Safety
    /// `self + displacement_offset` must be a readable `i32`.
    #[must_use]
    pub unsafe fn resolve_relative(self, displacement_offset: usize, instruction_length: usize) -> Self {
        let displacement = unsafe { self.field(displacement_offset).read::<i32>() };
        self.field(instruction_length).offset(displacement as isize)
    }
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:#018x}", self.0)
    }
}

impl Add<usize> for Address {
    type Output = Self;

    fn add(self, offset: usize) -> Self {
        self.field(offset)
    }
}

impl Sub for Address {
    type Output = isize;

    /// The signed distance between two addresses, in bytes.
    ///
    /// Wrapping is the intent: subtracting a higher address from a lower one
    /// is a legitimate question with a negative answer.
    #[allow(clippy::cast_possible_wrap)]
    fn sub(self, other: Self) -> isize {
        self.0.wrapping_sub(other.0) as isize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rva_and_address_render_as_hexadecimal() {
        assert_eq!(Rva::new(0x1234).to_string(), "+0x1234");
        assert_eq!(Address::new(0x7FF6_1234_5678).to_string(), "0x00007ff612345678");
    }

    #[test]
    fn address_arithmetic_is_signed_and_wrapping() {
        let base = Address::new(0x1000);

        assert_eq!(base.field(0x20), Address::new(0x1020));
        assert_eq!(base.offset(-0x10), Address::new(0xFF0));
        assert_eq!(Address::new(0x1020) - base, 0x20);
        assert_eq!(base - Address::new(0x1020), -0x20);
    }

    #[test]
    fn rva_shifting_saturates_rather_than_wrapping() {
        assert_eq!(Rva::new(4).shifted(-16), Rva::ZERO);
        assert_eq!(Rva::new(u32::MAX) + 16, Rva::new(u32::MAX));
    }

    #[test]
    fn null_addresses_are_recognised() {
        assert!(Address::NULL.is_null());
        assert!(Rva::ZERO.is_null());
        assert!(!Address::new(1).is_null());
    }

    #[test]
    fn reads_and_writes_go_through_a_real_pointer() {
        let mut cell: u64 = 0xDEAD_BEEF;
        let address = Address::from_ptr(&raw mut cell);

        // SAFETY: `address` points at a live, aligned `u64` owned by this frame.
        unsafe {
            assert_eq!(address.read::<u64>(), 0xDEAD_BEEF);
            address.write::<u64>(7);
        }
        assert_eq!(cell, 7);
    }

    #[test]
    fn deref_short_circuits_on_null() {
        // SAFETY: the null case never dereferences anything.
        assert!(unsafe { Address::NULL.deref() }.is_null());
    }

    #[test]
    fn relative_displacements_resolve_from_the_end_of_the_instruction() {
        // E8 xx xx xx xx: a five-byte call whose displacement starts at +1.
        let instruction: [u8; 5] = [0xE8, 0x10, 0x00, 0x00, 0x00];
        let address = Address::from_ptr(instruction.as_ptr());

        // SAFETY: the displacement lies inside the array above.
        let target = unsafe { address.resolve_relative(1, 5) };
        assert_eq!(target, address.field(5 + 0x10));
    }
}
