//! Looking around an object without falling off the end of it.
//!
//! Some layout questions have no static answer. A field offset can be read out
//! of a disassembly when some function happens to touch it, but often nothing
//! does in any way a reader can recognise — and then the honest way to find it
//! is to look at a live object and see what is actually there.
//!
//! That means dereferencing candidate pointers, which is exactly how a client
//! crashes a game. Every read here is guarded by asking the kernel whether the
//! page is committed and readable first, so an unmapped candidate is rejected
//! rather than faulted on.

use core::mem::MaybeUninit;

use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY,
    PAGE_READWRITE, PAGE_WRITECOPY,
};

use crate::address::Address;

/// Protection values that permit a read.
const READABLE: u32 = PAGE_READONLY
    | PAGE_READWRITE
    | PAGE_WRITECOPY
    | PAGE_EXECUTE_READ
    | PAGE_EXECUTE_READWRITE
    | PAGE_EXECUTE_WRITECOPY;

/// Whether `length` bytes at `address` can be read without faulting.
///
/// Asks the kernel rather than guessing. A guard page is treated as
/// unreadable: touching one does not fault, it fires the guard, which for a
/// stack would quietly move the game's guard page and corrupt its growth.
pub fn is_readable(address: Address, length: usize) -> bool {
    if address.is_null() || length == 0 {
        return false;
    }

    let mut info = MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();

    // SAFETY: `VirtualQuery` only writes the buffer, whose size we state, and
    // reads nothing at `address` itself.
    let written = unsafe {
        VirtualQuery(
            address.as_ptr(),
            info.as_mut_ptr(),
            core::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };

    if written == 0 {
        return false;
    }

    // SAFETY: the call above reported it filled the structure.
    let info = unsafe { info.assume_init() };

    if info.State != MEM_COMMIT
        || info.Protect & PAGE_GUARD != 0
        || info.Protect & PAGE_NOACCESS != 0
        || info.Protect & READABLE == 0
    {
        return false;
    }

    // The region must also be long enough to cover the whole read.
    let region_end = Address::from_ptr(info.BaseAddress.cast::<u8>()).field(info.RegionSize);
    address.field(length) <= region_end
}

/// Reads a pointer, or `None` if the location is not readable.
pub fn read_pointer(address: Address) -> Option<Address> {
    read_value::<Address>(address)
}

/// Reads a `T`, or `None` if the memory holding it is not readable.
///
/// Any read at an offset from a profile should go through this. An offset from
/// an unverified source is exactly the kind that lands on nothing, and the
/// difference between `None` and a crash in the user's game is this check.
///
/// `T` must be plain data: the bytes are whatever the game put there, so a
/// type with invalid bit patterns — a `bool`, a reference, an enum — could be
/// materialised in a state the language says is impossible.
pub fn read_value<T: Copy>(address: Address) -> Option<T> {
    if !is_readable(address, core::mem::size_of::<T>()) {
        return None;
    }

    // SAFETY: the region was just confirmed committed and readable, and `T` is
    // plain data per this function's contract.
    Some(unsafe { address.read::<T>() })
}

/// Whether `candidate` points at an object whose first field is `vtable`.
///
/// This is the cheapest reliable identity test C++ offers: an object of a
/// polymorphic class begins with its primary vtable pointer, and no other
/// class shares it.
pub fn is_instance_of(candidate: Address, vtable: Address) -> bool {
    read_pointer(candidate).is_some_and(|vptr| vptr == vtable)
}

/// One place inside an object that points at something recognisable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoundField {
    /// Byte offset from the start of the object.
    pub offset: usize,
    /// What the pointer there refers to.
    pub target: Address,
}

/// Finds the offsets within an object that hold a pointer to an instance of
/// the class identified by `vtable`.
///
/// Returns every match rather than the first: one hit is an answer, several
/// mean the object holds more than one reference and a human has to decide
/// which is the one being looked for.
pub fn find_fields_pointing_at(
    object: Address,
    span: usize,
    vtable: Address,
    limit: usize,
) -> Vec<FoundField> {
    let mut found = Vec::new();
    if object.is_null() || vtable.is_null() {
        return found;
    }

    let stride = core::mem::size_of::<usize>();
    for offset in (0..span).step_by(stride) {
        let Some(candidate) = read_pointer(object.field(offset)) else {
            // A hole in the object's own pages: nothing further is reliable,
            // but later pages may well be mapped again, so keep going.
            continue;
        };

        if is_instance_of(candidate, vtable) {
            found.push(FoundField { offset, target: candidate });
            if found.len() >= limit {
                break;
            }
        }
    }

    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_memory_is_readable() {
        let value = 0x1234_u64;
        assert!(is_readable(Address::from_ptr(&raw const value), 8));
    }

    #[test]
    fn null_and_unmapped_addresses_are_not() {
        assert!(!is_readable(Address::NULL, 8));
        assert!(!is_readable(Address::new(0x10), 8));
        // Far above anything a 64-bit user process maps.
        assert!(!is_readable(Address::new(0x7FFF_FFFF_0000), 8));
    }

    #[test]
    fn a_zero_length_read_is_rejected() {
        let value = 0_u64;
        assert!(!is_readable(Address::from_ptr(&raw const value), 0));
    }

    #[test]
    fn reading_an_unmapped_pointer_gives_nothing_rather_than_crashing() {
        assert_eq!(read_pointer(Address::new(0x10)), None);
        assert_eq!(read_pointer(Address::NULL), None);
    }

    #[test]
    fn reading_an_unmapped_value_gives_nothing_rather_than_crashing() {
        assert_eq!(read_value::<u64>(Address::new(0x10)), None);
        assert_eq!(read_value::<f32>(Address::NULL), None);
    }

    #[test]
    fn reading_live_memory_works() {
        let value: f32 = 1080.0;
        assert_eq!(read_value::<f32>(Address::from_ptr(&raw const value)), Some(1080.0));
    }

    #[test]
    fn an_object_is_recognised_by_its_first_field() {
        // Stand in for a vtable and an object that points at it.
        let vtable = [0_usize; 4];
        let vtable_address = Address::from_ptr(vtable.as_ptr());

        let object = [vtable_address.get(), 0, 0];
        let object_address = Address::from_ptr(object.as_ptr());

        assert!(is_instance_of(object_address, vtable_address));
        assert!(!is_instance_of(object_address, Address::new(0x1234)));
    }

    #[test]
    fn a_reference_is_found_at_its_offset() {
        let vtable = [0_usize; 4];
        let vtable_address = Address::from_ptr(vtable.as_ptr());

        // The "instance": first field is the vtable pointer.
        let instance = [vtable_address.get(), 7, 7];
        let instance_address = Address::from_ptr(instance.as_ptr());

        // The "owner": holds the instance pointer at offset 0x10.
        let owner = [0_usize, 0, instance_address.get(), 0];
        let owner_address = Address::from_ptr(owner.as_ptr());

        let found = find_fields_pointing_at(owner_address, 0x20, vtable_address, 4);

        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0], FoundField { offset: 0x10, target: instance_address });
    }

    #[test]
    fn searching_a_null_object_finds_nothing() {
        assert!(find_fields_pointing_at(Address::NULL, 0x100, Address::new(8), 4).is_empty());
        assert!(find_fields_pointing_at(Address::new(8), 0x100, Address::NULL, 4).is_empty());
    }
}
