//! Catching the command queue the game presents from.
//!
//! Drawing over a Direct3D 12 frame needs the game's own `ID3D12CommandQueue`
//! — the interop device is built on it, and that is what makes the client's
//! drawing ordered against the game's rather than racing it. The queue is not
//! obtainable by asking: `IDXGISwapChain::GetDevice` hands back the *device*,
//! and a Direct3D 12 swap chain will not give up the queue it was created
//! with. Asking for it is the mistake this module exists to correct — it fails
//! with `E_NOINTERFACE`, which says exactly what it means.
//!
//! There is one place every queue announces itself: `ExecuteCommandLists` is
//! called on it, by the game, many times a frame. Standing in front of that
//! call gives the queue as its `this`. The address comes from a queue of the
//! client's own making, the same trick and for the same reason as the swap
//! chain's `Present`: one implementation inside `d3d12.dll`, so one function
//! pointer for every queue in the process.
//!
//! Only a direct queue is taken. A game submits copy and compute work on
//! queues of their own, and building an interop device on one of those would
//! synchronise the client's drawing against the wrong thing.

use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::panic::{catch_unwind, AssertUnwindSafe};

use violence_core::info;
use violence_memory::{Address, Detour, HookError};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::{
    D3D12CreateDevice, ID3D12CommandQueue, ID3D12Device, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_COMMAND_QUEUE_DESC,
};

const TARGET: &str = "render";

/// `void ID3D12CommandQueue::ExecuteCommandLists(this, UINT count, ID3D12CommandList* const*)`.
type ExecuteCommandLists = unsafe extern "system" fn(*mut c_void, u32, *const *mut c_void);

/// The trampoline back into the real `ExecuteCommandLists`.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// The game's direct queue, once one has submitted anything.
///
/// A raw pointer rather than an owned interface, deliberately. Owning it would
/// mean holding a reference from a static that outlives every reasonable
/// teardown order, and the queue a game presents from is created before the
/// client is injected and released after it is gone. Borrowed at the moment of
/// use, which is inside a call the game itself is making.
static QUEUE: AtomicUsize = AtomicUsize::new(0);

/// The game's direct command queue, if one has been seen.
///
/// # Safety
/// The returned interface is borrowed from a queue this module does not own.
/// It is valid while the game is running and must not be kept past the call
/// that asked for it.
pub unsafe fn captured() -> Option<ID3D12CommandQueue> {
    let raw = QUEUE.load(Ordering::Relaxed);
    if raw == 0 {
        return None;
    }

    let pointer = raw as *mut c_void;
    // SAFETY: the pointer was recorded from a live queue inside one of its own
    // methods; cloning it takes a reference of the client's own, which is what
    // makes the returned value safe to hold for the length of a frame.
    unsafe { ID3D12CommandQueue::from_raw_borrowed(&pointer) }.cloned()
}

/// Whether the queue this module is waiting for has turned up.
pub fn is_captured() -> bool {
    QUEUE.load(Ordering::Relaxed) != 0
}

/// Whether a queue is the kind the client can build on.
fn is_direct(queue: &ID3D12CommandQueue) -> bool {
    // SAFETY: a live queue being asked to describe itself.
    unsafe { queue.GetDesc() }.Type == D3D12_COMMAND_LIST_TYPE_DIRECT
}

/// Records the first direct queue to submit anything.
fn observe(queue: *mut c_void) {
    if QUEUE.load(Ordering::Relaxed) != 0 {
        return;
    }

    // SAFETY: the pointer is the `this` of a live queue, inside one of its own
    // methods. Borrowed for the length of this function only.
    let Some(borrowed) = (unsafe { ID3D12CommandQueue::from_raw_borrowed(&queue) }) else {
        return;
    };

    if !is_direct(borrowed) {
        return;
    }

    QUEUE.store(queue as usize, Ordering::Relaxed);
    info!(TARGET, "the game submits on direct queue {}", Address::from_ptr(queue));
}

/// Stands in front of every queue's `ExecuteCommandLists`.
///
/// # Safety
/// Installed only over a function with this exact signature.
unsafe extern "system" fn execute_command_lists(
    queue: *mut c_void,
    count: u32,
    lists: *const *mut c_void,
) {
    // A panic here would unwind into the graphics runtime.
    let _ = catch_unwind(AssertUnwindSafe(|| observe(queue)));

    let original = ORIGINAL.load(Ordering::Relaxed);
    if original == 0 {
        return;
    }

    // SAFETY: the trampoline was produced for this exact signature, and every
    // argument is passed through untouched.
    unsafe { core::mem::transmute::<usize, ExecuteCommandLists>(original)(queue, count, lists) };
}

/// The address of `ID3D12CommandQueue::ExecuteCommandLists`.
///
/// Read out of a queue this process makes and immediately drops, because the
/// method belongs to the runtime rather than to any particular queue.
fn address() -> Option<Address> {
    let mut device: Option<ID3D12Device> = None;

    // SAFETY: no adapter means the default one, and the out parameter is a
    // live local of the interface asked for.
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &raw mut device) }.ok()?;
    let device = device?;

    let description = D3D12_COMMAND_QUEUE_DESC {
        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
        ..Default::default()
    };

    // SAFETY: a live device and a description of the plainest possible queue.
    let queue: ID3D12CommandQueue =
        unsafe { device.CreateCommandQueue(&raw const description) }.ok()?;

    // By field rather than by slot number, as everywhere else here.
    Some(Address::new(queue.vtable().ExecuteCommandLists as usize))
}

/// Starts watching for the game's queue.
///
/// # Errors
/// If no Direct3D 12 queue could be made to read the address from, or if the
/// address could not be detoured.
pub fn watch() -> Result<Detour, HookError> {
    let Some(target) = address() else {
        return Err(HookError::NullAddress {
            name: "ID3D12CommandQueue::ExecuteCommandLists".to_owned(),
        });
    };

    // SAFETY: the address came out of a command queue's own virtual table, so
    // it is the first byte of `ExecuteCommandLists`; the detour takes the same
    // three arguments and returns nothing.
    let replacement: ExecuteCommandLists = execute_command_lists;
    let detour = unsafe {
        Detour::attach(
            "ID3D12CommandQueue::ExecuteCommandLists",
            target,
            Address::new(replacement as *const () as usize),
        )
    }?;

    ORIGINAL.store(detour.trampoline().get(), Ordering::Relaxed);
    info!(TARGET, "watching for the game's command queue at {target}");

    Ok(detour)
}

/// Stops recording queues, for a caller taking the hook down.
pub fn shutting_down() {
    QUEUE.store(0, Ordering::Relaxed);
}
