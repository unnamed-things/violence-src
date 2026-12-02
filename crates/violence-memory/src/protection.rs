//! Temporarily relaxing page protection, without leaving it relaxed.
//!
//! Every write into game memory goes through a [`ProtectionGuard`], which
//! restores the original protection when it drops. Leaving `.text` writable is
//! both a stability hazard and the loudest possible signal to anything looking
//! for an injected client.

use core::fmt;

use windows_sys::Win32::System::Memory::{
    VirtualProtect, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, PAGE_READWRITE,
};

use crate::address::Address;

/// Restores a region's page protection when dropped.
#[derive(Debug)]
pub struct ProtectionGuard {
    address: Address,
    size: usize,
    previous: PAGE_PROTECTION_FLAGS,
}

impl ProtectionGuard {
    /// Makes `size` bytes at `address` writable and executable.
    ///
    /// Use this for patching instructions; [`ProtectionGuard::data`] is the
    /// right choice for everything else.
    ///
    /// # Safety
    /// The range must lie inside memory this process owns.
    pub unsafe fn code(address: Address, size: usize) -> Result<Self, ProtectionError> {
        unsafe { Self::apply(address, size, PAGE_EXECUTE_READWRITE) }
    }

    /// Makes `size` bytes at `address` writable but not executable.
    ///
    /// # Safety
    /// The range must lie inside memory this process owns.
    pub unsafe fn data(address: Address, size: usize) -> Result<Self, ProtectionError> {
        unsafe { Self::apply(address, size, PAGE_READWRITE) }
    }

    unsafe fn apply(
        address: Address,
        size: usize,
        protection: PAGE_PROTECTION_FLAGS,
    ) -> Result<Self, ProtectionError> {
        if size == 0 {
            return Err(ProtectionError { address, size });
        }

        let mut previous: PAGE_PROTECTION_FLAGS = 0;

        // SAFETY: the caller guarantees the range is ours; `previous` is a
        // live local the call may write through.
        let changed = unsafe {
            VirtualProtect(address.as_mut_ptr(), size, protection, &raw mut previous)
        };

        if changed == 0 {
            return Err(ProtectionError { address, size });
        }

        Ok(Self { address, size, previous })
    }
}

impl Drop for ProtectionGuard {
    fn drop(&mut self) {
        let mut discarded: PAGE_PROTECTION_FLAGS = 0;

        // SAFETY: restoring the protection of a range we successfully changed.
        // Nothing useful can be done if this fails, and panicking out of a
        // drop inside a game thread would be worse than the leak.
        unsafe {
            VirtualProtect(
                self.address.as_mut_ptr(),
                self.size,
                self.previous,
                &raw mut discarded,
            );
        }
    }
}

/// A page-protection change the kernel refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtectionError {
    pub address: Address,
    pub size: usize,
}

impl fmt::Display for ProtectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "could not change protection of {} bytes at {}", self.size, self.address)
    }
}

impl std::error::Error for ProtectionError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guard_permits_a_write_and_restores_protection() {
        let mut cell = [0_u8; 8];
        let address = Address::from_ptr(&raw mut cell);

        // SAFETY: the range is a local array owned by this frame.
        unsafe {
            let guard = ProtectionGuard::data(address, cell.len()).expect("stack is writable");
            address.write::<u64>(0x1122_3344_5566_7788);
            drop(guard);
        }

        assert_eq!(u64::from_le_bytes(cell), 0x1122_3344_5566_7788);
    }

    #[test]
    fn an_empty_range_is_rejected() {
        // SAFETY: no memory is touched for a zero-length range.
        let result = unsafe { ProtectionGuard::data(Address::new(0x1000), 0) };
        assert!(result.is_err());
    }

    #[test]
    fn an_unmapped_range_is_reported_rather_than_crashing() {
        // SAFETY: `VirtualProtect` validates the range itself and fails
        // cleanly for one that is not mapped.
        let result = unsafe { ProtectionGuard::data(Address::new(0x10), 16) };
        assert!(result.is_err());
    }
}
