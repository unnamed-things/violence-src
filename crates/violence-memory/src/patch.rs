//! Reversible byte patches.
//!
//! A [`Patch`] owns the bytes it displaced and puts them back when it drops,
//! so a module that patches on enable and drops the patch on disable cannot
//! leave the game modified behind it.

use core::fmt;

use crate::address::Address;
use crate::protection::{ProtectionError, ProtectionGuard};

/// The single-byte `nop`, which is what unwanted instructions become.
const NOP: u8 = 0x90;

/// Bytes written over game code or data, remembered so they can be undone.
#[derive(Debug)]
pub struct Patch {
    address: Address,
    original: Vec<u8>,
    applied: bool,
}

impl Patch {
    /// Writes `bytes` at `address`, remembering what was there.
    ///
    /// # Safety
    /// `address` must be the start of at least `bytes.len()` bytes this
    /// process owns, and no other thread may be executing the instructions
    /// being replaced at the moment of the write.
    pub unsafe fn apply(address: Address, bytes: &[u8]) -> Result<Self, PatchError> {
        if bytes.is_empty() {
            return Err(PatchError::Empty);
        }

        // SAFETY: the caller guarantees the range is ours to modify.
        let guard = unsafe { ProtectionGuard::code(address, bytes.len()) }?;

        let mut original = vec![0_u8; bytes.len()];
        // SAFETY: the range is readable and writable while the guard is held,
        // and both buffers are exactly `bytes.len()` long.
        unsafe {
            core::ptr::copy_nonoverlapping(
                address.as_ptr::<u8>(),
                original.as_mut_ptr(),
                bytes.len(),
            );
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), address.as_mut_ptr::<u8>(), bytes.len());
        }
        drop(guard);

        Ok(Self { address, original, applied: true })
    }

    /// Replaces `length` bytes with `nop`s.
    ///
    /// # Safety
    /// As [`Patch::apply`].
    pub unsafe fn nop(address: Address, length: usize) -> Result<Self, PatchError> {
        unsafe { Self::apply(address, &vec![NOP; length]) }
    }

    /// Overwrites a function's first byte with `ret`, turning it into a no-op.
    ///
    /// # Safety
    /// As [`Patch::apply`]. The function must return `void` or a value the
    /// caller never reads, since `ret` leaves `rax` untouched.
    pub unsafe fn return_immediately(address: Address) -> Result<Self, PatchError> {
        unsafe { Self::apply(address, &[0xC3]) }
    }

    pub fn address(&self) -> Address {
        self.address
    }

    pub fn len(&self) -> usize {
        self.original.len()
    }

    pub fn is_empty(&self) -> bool {
        self.original.is_empty()
    }

    pub fn is_applied(&self) -> bool {
        self.applied
    }

    /// Restores the original bytes. Doing this twice is harmless.
    pub fn revert(&mut self) -> Result<(), PatchError> {
        if !self.applied {
            return Ok(());
        }

        // SAFETY: writing back exactly the bytes that were read from this
        // range when the patch was applied.
        unsafe {
            let guard = ProtectionGuard::code(self.address, self.original.len())?;
            core::ptr::copy_nonoverlapping(
                self.original.as_ptr(),
                self.address.as_mut_ptr::<u8>(),
                self.original.len(),
            );
            drop(guard);
        }

        self.applied = false;
        Ok(())
    }
}

impl Drop for Patch {
    fn drop(&mut self) {
        // A failure here means the page protection could not be restored, and
        // there is nothing sensible to do about it from a destructor.
        let _ = self.revert();
    }
}

/// Why a patch could not be applied or reverted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchError {
    /// The replacement was zero bytes long.
    Empty,
    /// The page protection could not be changed.
    Protection(ProtectionError),
}

impl From<ProtectionError> for PatchError {
    fn from(error: ProtectionError) -> Self {
        Self::Protection(error)
    }
}

impl fmt::Display for PatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("patch has no bytes"),
            Self::Protection(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for PatchError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applying_and_reverting_restores_the_original_bytes() {
        let mut target = [0x11_u8, 0x22, 0x33, 0x44];
        let address = Address::from_ptr(&raw mut target);

        // SAFETY: the range is a local array owned by this frame.
        let mut patch = unsafe { Patch::apply(address, &[0xAA, 0xBB]) }.unwrap();
        assert_eq!(target, [0xAA, 0xBB, 0x33, 0x44]);

        patch.revert().unwrap();
        assert_eq!(target, [0x11, 0x22, 0x33, 0x44]);
    }

    #[test]
    fn dropping_a_patch_reverts_it() {
        let mut target = [0x11_u8, 0x22];
        let address = Address::from_ptr(&raw mut target);

        // SAFETY: as above.
        drop(unsafe { Patch::nop(address, 2) }.unwrap());
        assert_eq!(target, [0x11, 0x22]);
    }

    #[test]
    fn nop_writes_the_right_byte() {
        let mut target = [0x00_u8; 3];
        let address = Address::from_ptr(&raw mut target);

        // SAFETY: as above.
        let patch = unsafe { Patch::nop(address, 3) }.unwrap();
        assert_eq!(target, [NOP; 3]);
        core::mem::forget(patch);
    }

    #[test]
    fn reverting_twice_is_harmless() {
        let mut target = [0x11_u8];
        let address = Address::from_ptr(&raw mut target);

        // SAFETY: as above.
        let mut patch = unsafe { Patch::apply(address, &[0xC3]) }.unwrap();
        patch.revert().unwrap();
        patch.revert().unwrap();

        assert_eq!(target, [0x11]);
        assert!(!patch.is_applied());
    }

    #[test]
    fn an_empty_patch_is_rejected() {
        // SAFETY: no memory is touched for an empty patch.
        let result = unsafe { Patch::apply(Address::new(0x1000), &[]) };
        assert_eq!(result.unwrap_err(), PatchError::Empty);
    }
}
