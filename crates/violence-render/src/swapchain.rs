//! Standing in front of the game's `Present`.
//!
//! Everything the game finally shows goes through one call —
//! `IDXGISwapChain::Present` — and a client that hooks it can draw over the
//! finished frame with its own graphics device rather than through the game's
//! interface renderer. That is what buys real fonts, real blending and a
//! coordinate system that is simply pixels.
//!
//! The awkward part is finding the address. There is no way to ask Windows for
//! a swap chain somebody else made, so the trick — which every client uses —
//! is to make one of your own and read the function pointer out of *its*
//! virtual table. The two swap chains are different objects but the same
//! class, implemented once inside `dxgi.dll`, so the pointer is the same one
//! the game's own call goes through.
//!
//! Two details make that work here where the obvious version does not:
//!
//! * The dummy is a **composition** swap chain, not a windowed one. A packaged
//!   app cannot create a swap chain on an `HWND`, so asking for one fails
//!   inside the very process this has to run in.
//! * The address comes out of the generated virtual-table *structure*, by
//!   field name, rather than by counting slots. `Present` is at index eight if
//!   you add up `IUnknown`, `IDXGIObject` and `IDXGIDeviceSubObject` correctly
//!   — and there is no reason to do that arithmetic by hand when the binding
//!   already names the field.
//!
//! Direct3D 12 needs no special handling here. A game on 12 still presents
//! through the same `dxgi.dll` swap chain, so the same hook catches it; what
//! differs is only what can be done with the back buffer afterwards, which is
//! why [`Backend`] is reported rather than assumed.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;

use violence_core::math::Vec2;
use violence_core::{error, info, warn};
use violence_memory::{Address, Detour, HookError};
use violence_sdk::render::Renderer;

use crate::overlay::Overlay;
use windows::core::{Error as WindowsError, Interface, Result as WindowsResult};
use windows::Win32::Foundation::{E_FAIL, HMODULE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Direct3D12::{ID3D12CommandQueue, ID3D12Device};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory2, IDXGISwapChain, IDXGISwapChain1, IDXGISwapChain3,
    DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::WinRT::ICoreWindowInterop;

const TARGET: &str = "render";

/// The size of the throwaway swap chain, which is never shown to anyone.
///
/// One pixel would do; a small square is used instead because a zero or
/// one-pixel surface is the kind of edge case a driver is entitled to reject.
const DUMMY_SIDE: u32 = 8;

/// How many buffers the dummy asks for. Flip models require at least two.
const DUMMY_BUFFERS: u32 = 2;

/// `HRESULT IDXGISwapChain::Present(IDXGISwapChain*, UINT sync, UINT flags)`.
type Present = unsafe extern "system" fn(*mut c_void, u32, u32) -> i32;

/// What a frame handler is: whatever the client wants drawn, given a surface.
///
/// A plain function pointer rather than a boxed closure, because it is read
/// from a render thread on every frame and a function pointer needs no lock
/// to be read safely.
pub type FrameHandler = fn(&mut dyn Renderer);

/// The trampoline back into the real `Present`.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// The trampoline back into the real `ResizeBuffers`.
static ORIGINAL_RESIZE: AtomicUsize = AtomicUsize::new(0);

/// What to draw each frame, if the client has said.
static HANDLER: AtomicUsize = AtomicUsize::new(0);

/// The width and height, in interface units, the client wants to draw in.
///
/// Two halves of a `Vec2` as bit patterns, because they are written from the
/// client's thread and read from the render thread and there is no atomic
/// pair. Reading one half of an old value and one of a new one is harmless:
/// the worst case is one frame laid out against a size that was true a moment
/// ago.
static UNIT_WIDTH: AtomicU32 = AtomicU32::new(0);
static UNIT_HEIGHT: AtomicU32 = AtomicU32::new(0);

/// Everything needed to draw on the game's back buffer.
///
/// Built on the first frame, because it needs the game's own command queue,
/// and dropped whenever the swap chain changes shape.
static OVERLAY: Mutex<Option<Overlay>> = Mutex::new(None);

/// Says what to draw each frame.
///
/// Until this is called the hook does nothing but count frames, which is the
/// right default: a renderer that draws before anybody asked is a renderer
/// that draws in the menu of a game nobody has injected a client into yet.
pub fn set_frame_handler(handler: FrameHandler) {
    HANDLER.store(handler as *const () as usize, Ordering::Relaxed);
}

/// Says how large the screen is in the units the client draws in.
///
/// Anything other than the real pixel size becomes a scale transform, which is
/// how the client keeps drawing in the game's interface units after moving off
/// the game's own renderer.
pub fn set_interface_size(size: Vec2) {
    UNIT_WIDTH.store(size.x.to_bits(), Ordering::Relaxed);
    UNIT_HEIGHT.store(size.y.to_bits(), Ordering::Relaxed);
}

/// The size the client last asked to draw in.
fn interface_size() -> Option<Vec2> {
    let size = Vec2::new(
        f32::from_bits(UNIT_WIDTH.load(Ordering::Relaxed)),
        f32::from_bits(UNIT_HEIGHT.load(Ordering::Relaxed)),
    );

    (size.x > 0.0 && size.y > 0.0).then_some(size)
}

/// Whether the client's own renderer is drawing frames.
///
/// The client asks so that it can stop drawing through the game's interface
/// renderer, which would otherwise put everything on screen twice.
pub fn is_drawing() -> bool {
    DRAWN.load(Ordering::Relaxed) > 0
}

/// How many frames the client has actually drawn on.
static DRAWN: AtomicU64 = AtomicU64::new(0);

/// Whether the reason the client cannot draw has already been said.
static COMPLAINED: AtomicBool = AtomicBool::new(false);

/// How many frames have gone through the hook.
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// The window the game is presenting into, once a frame has said which.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// The window the game draws into, if a frame has been presented.
///
/// Worth having far beyond graphics: it is the window whose messages carry the
/// keyboard, and it is not findable by enumeration. A packaged app's real
/// input window is a `Windows.UI.Core.CoreWindow` parented to a frame window
/// belonging to an entirely different process, so `EnumWindows` — which walks
/// top-level windows only — never reaches it.
///
/// The swap chain knows, because it was created for that window.
pub fn core_window() -> Option<isize> {
    match WINDOW.load(Ordering::Relaxed) {
        0 => None,
        window => Some(window),
    }
}

/// What the game is drawing with, which decides how its back buffer can be
/// reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The straightforward case: the back buffer is a surface Direct2D can be
    /// pointed at directly.
    Direct3D11,
    /// Presenting from a command queue. Drawing over this needs an interop
    /// device, because Direct2D cannot address a Direct3D 12 resource.
    Direct3D12,
    /// The swap chain answered to neither, which is not something this client
    /// knows how to draw on.
    Unknown,
}

impl core::fmt::Display for Backend {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let name = match self {
            Self::Direct3D11 => "Direct3D 11",
            Self::Direct3D12 => "Direct3D 12",
            Self::Unknown => "an unrecognised device",
        };
        formatter.write_str(name)
    }
}

impl Backend {
    /// Asks a live swap chain what made it.
    ///
    /// Ordered by what the answer costs the client rather than by likelihood:
    /// a swap chain that answers to `ID3D11Device` can be drawn on today, and
    /// the rest is a question of how much machinery is needed first.
    fn of(swapchain: &IDXGISwapChain) -> Self {
        // SAFETY: `GetDevice` is a query on a live object and returns an error
        // rather than misbehaving when the interface is not supported.
        unsafe {
            if swapchain.GetDevice::<ID3D11Device>().is_ok() {
                return Self::Direct3D11;
            }

            if swapchain.GetDevice::<ID3D12Device>().is_ok()
                || swapchain.GetDevice::<ID3D12CommandQueue>().is_ok()
            {
                return Self::Direct3D12;
            }
        }

        Self::Unknown
    }
}

/// Why the swap chain's `Present` could not be reached.
#[derive(Debug, Clone)]
pub enum RenderError {
    /// No graphics device could be created to build a dummy swap chain with.
    NoDevice(String),
    /// The dummy swap chain itself could not be made.
    NoSwapChain(String),
    /// The address was found but could not be detoured.
    Hook(HookError),
}

impl core::fmt::Display for RenderError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoDevice(reason) => write!(formatter, "no graphics device: {reason}"),
            Self::NoSwapChain(reason) => write!(formatter, "no swap chain to read: {reason}"),
            Self::Hook(error) => write!(formatter, "{error}"),
        }
    }
}

impl core::error::Error for RenderError {}

/// A graphics device, made only so that a swap chain can be made from it.
///
/// Hardware first and the software renderer second: the address wanted is the
/// same either way, because it belongs to `dxgi.dll` rather than to the
/// driver, so a machine that refuses to give out a second hardware device
/// still yields the right answer.
fn scratch_device() -> WindowsResult<ID3D11Device> {
    let mut failure = None;

    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device = None;

        // SAFETY: every out parameter is a live local, and the flags are the
        // documented ones for a device Direct2D could later share.
        let created = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                None,
            )
        };

        match created {
            Ok(()) => {
                if let Some(device) = device {
                    return Ok(device);
                }
            }
            // Kept so the caller learns why the *last* attempt failed rather
            // than being told something generic about all of them.
            Err(error) => failure = Some(error),
        }
    }

    Err(failure.unwrap_or_else(|| WindowsError::new(E_FAIL, "no driver produced a device")))
}

/// The two addresses this module stands in front of.
#[derive(Debug, Clone, Copy)]
struct Entries {
    present: Address,
    resize: Address,
}

/// The addresses, read out of a swap chain of this process's own making.
fn entries() -> Result<Entries, RenderError> {
    let device = scratch_device().map_err(|error| RenderError::NoDevice(error.to_string()))?;

    // SAFETY: no arguments beyond the interface being asked for.
    let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory1() }
        .map_err(|error| RenderError::NoSwapChain(error.to_string()))?;

    let description = DXGI_SWAP_CHAIN_DESC1 {
        Width: DUMMY_SIDE,
        Height: DUMMY_SIDE,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: DUMMY_BUFFERS,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        ..Default::default()
    };

    // Composition rather than windowed. A packaged app is not allowed a swap
    // chain on an `HWND`, and this code runs inside one.
    //
    // SAFETY: the device and the description are live, and no output is
    // restricted.
    let dummy = unsafe { factory.CreateSwapChainForComposition(&device, &raw const description, None) }
        .map_err(|error| RenderError::NoSwapChain(error.to_string()))?;

    // By field rather than by slot number. The generated table names each
    // method where the interface declares it, so there is no index to count
    // and none to get wrong.
    let table = &dummy.vtable().base__;

    Ok(Entries {
        present: Address::new(table.Present as usize),
        resize: Address::new(table.ResizeBuffers as usize),
    })
}

/// What a frame handler is told about the frame it is being given.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    /// The swap chain about to present, borrowed for the length of the call.
    pub swapchain: *mut c_void,
    pub backend: Backend,
    /// How many frames have been through the hook, this one included.
    pub index: u64,
}

/// The hook on `Present`, alive for as long as the returned value is held.
#[derive(Debug)]
pub struct PresentHook {
    detour: Detour,
    resize: Detour,
    /// Absent where the game is not on Direct3D 12, and where watching failed.
    queue: Option<Detour>,
    backend: Backend,
}

impl PresentHook {
    /// What the first frame turned out to be drawn with.
    ///
    /// `Unknown` until a frame has actually arrived, because the answer comes
    /// from the game's own swap chain rather than from the dummy.
    pub const fn backend(&self) -> Backend {
        self.backend
    }

    pub fn frames(&self) -> u64 {
        FRAMES.load(Ordering::Relaxed)
    }

    /// Hands the detours over to whoever keeps the client's hooks.
    ///
    /// Both, and in this order: the resize hook has to come off last, because
    /// it is what stops the client holding a back buffer at the moment the
    /// game wants to replace one.
    pub fn into_detours(self) -> Vec<Detour> {
        let mut detours = vec![self.detour, self.resize];
        detours.extend(self.queue);
        detours
    }
}

/// The detour that stands in front of the game's `Present`.
///
/// # Safety
/// Installed only over a function with this exact signature.
unsafe extern "system" fn present(swapchain: *mut c_void, sync: u32, flags: u32) -> i32 {
    let index = FRAMES.fetch_add(1, Ordering::Relaxed) + 1;

    // A panic here would unwind into the graphics runtime.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if index == 1 {
            report_first_frame(swapchain);
        }
    }));

    // A panic while drawing would unwind into the graphics runtime, and a
    // failure to draw must never stop the game presenting.
    let _ = catch_unwind(AssertUnwindSafe(|| draw_frame(swapchain)));

    let original = ORIGINAL.load(Ordering::Relaxed);
    if original == 0 {
        return 0;
    }

    // SAFETY: the trampoline was produced for this exact signature, and every
    // argument is passed through untouched.
    unsafe { core::mem::transmute::<usize, Present>(original)(swapchain, sync, flags) }
}

/// Draws the client's own interface onto the frame about to be presented.
///
/// Everything here is conditional, and each condition is a real state the
/// client passes through: nothing has asked to be drawn yet, the screen's size
/// in the client's own units is not known yet, or the back buffers have
/// changed shape and the overlay has to be built again.
fn draw_frame(swapchain: *mut c_void) {
    let handler = HANDLER.load(Ordering::Relaxed);
    if handler == 0 {
        return;
    }

    let Some(units) = interface_size() else {
        return;
    };

    // SAFETY: the pointer is the `this` of a live swap chain the runtime is in
    // the middle of a call on, borrowed rather than taken.
    let Some(chain) = (unsafe { IDXGISwapChain::from_raw_borrowed(&swapchain) }) else {
        return;
    };

    let Ok(chain) = chain.cast::<IDXGISwapChain3>() else {
        return;
    };

    let Ok(mut held) = OVERLAY.lock() else {
        return;
    };

    // Rebuilt rather than resized: the back buffers are new objects after a
    // resize, and everything the overlay holds refers to the old ones.
    if held.as_ref().is_some_and(|overlay| !overlay.fits(&chain)) {
        *held = None;
    }

    if held.is_none() {
        // SAFETY: borrowed for the length of this frame and no longer, which
        // is inside a call the game is making on the queue's own object.
        let Some(queue) = (unsafe { crate::queue::captured() }) else {
            // Not a failure. The queue announces itself the first time the
            // game submits work, which is normally within a frame or two of
            // the client attaching.
            return;
        };

        match Overlay::create(&chain, &queue) {
            Ok(overlay) => {
                info!(TARGET, "drawing on the game's back buffer: {overlay:?}");
                *held = Some(overlay);
            }
            Err(reason) => {
                // Once, and only once: a failure here repeats every frame and
                // the reason does not change between them.
                if !COMPLAINED.swap(true, Ordering::Relaxed) {
                    error!(TARGET, "cannot draw on the back buffer: {reason}");
                }
                return;
            }
        }
    }

    let Some(overlay) = held.as_ref() else {
        return;
    };

    // SAFETY: `handler` was stored by `set_frame_handler` from a value of
    // exactly this type and is never anything else.
    let handler: FrameHandler = unsafe { core::mem::transmute::<usize, FrameHandler>(handler) };

    if overlay.frame(&chain, units, |canvas| handler(canvas)).is_some() {
        DRAWN.fetch_add(1, Ordering::Relaxed);
    }
}

/// `HRESULT IDXGISwapChain::ResizeBuffers(count, width, height, format, flags)`.
type ResizeBuffers = unsafe extern "system" fn(*mut c_void, u32, u32, u32, i32, u32) -> i32;

/// Lets go of the back buffers before the game replaces them.
///
/// Not an optimisation. `ResizeBuffers` fails outright while anything still
/// holds a reference to a back buffer, so a client that kept its own would
/// break the game's window resizing rather than merely its own drawing.
///
/// # Safety
/// Installed only over a function with this exact signature.
unsafe extern "system" fn resize_buffers(
    swapchain: *mut c_void,
    count: u32,
    width: u32,
    height: u32,
    format: i32,
    flags: u32,
) -> i32 {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(mut held) = OVERLAY.lock() {
            if held.is_some() {
                info!(TARGET, "letting go of the back buffers for a resize");
                *held = None;
            }
        }
    }));

    let original = ORIGINAL_RESIZE.load(Ordering::Relaxed);
    if original == 0 {
        return 0;
    }

    // SAFETY: the trampoline was produced for this exact signature, and every
    // argument is passed through untouched.
    unsafe {
        core::mem::transmute::<usize, ResizeBuffers>(original)(
            swapchain, count, width, height, format, flags,
        )
    }
}

/// The window a swap chain was created for.
///
/// Only a swap chain made for a core window has one, which is the case in a
/// packaged app. The interop interface is the documented bridge from the
/// `WinRT` object to the window handle underneath it.
fn window_of(swapchain: &IDXGISwapChain) -> Option<isize> {
    let chain = swapchain.cast::<IDXGISwapChain1>().ok()?;

    // SAFETY: a live swap chain; the call reports an error rather than
    // misbehaving when there is no core window behind it.
    let core = unsafe { chain.GetCoreWindow::<windows::core::IUnknown>() }.ok()?;
    let interop = core.cast::<ICoreWindowInterop>().ok()?;

    // SAFETY: the interop interface was obtained from the object it belongs to.
    let window = unsafe { interop.WindowHandle() }.ok()?;

    Some(window.0 as isize)
}

/// Says once what the game presents with, and takes note of its window.
///
/// Both are things that cannot be worked out ahead of time, and both decide
/// how the rest of the client has to be built.
fn report_first_frame(swapchain: *mut c_void) {
    let address = Address::from_ptr(swapchain);

    // SAFETY: the pointer is the `this` of a live `IDXGISwapChain` the runtime
    // is in the middle of a call on. Borrowed, not owned: `from_raw_borrowed`
    // does not take a reference the client would have to give back.
    let Some(chain) = (unsafe { IDXGISwapChain::from_raw_borrowed(&swapchain) }) else {
        warn!(TARGET, "the first frame's swap chain could not be read");
        return;
    };

    let backend = Backend::of(chain);
    info!(TARGET, "first frame presented; swap chain {address}, drawn with {backend}");

    if let Some(window) = window_of(chain) {
        WINDOW.store(window, Ordering::Relaxed);
        info!(TARGET, "the game presents into window {window:#x}");
    } else {
        warn!(TARGET, "the swap chain names no core window");
    }
}

/// Stands in front of the swap chain's `Present`.
///
/// # Errors
/// If no swap chain could be made to read the address from, or if the address
/// could not be detoured.
pub fn install() -> Result<PresentHook, RenderError> {
    let found = entries()?;
    info!(TARGET, "IDXGISwapChain::Present is at {}", found.present);

    // SAFETY: the address came out of a swap chain's own virtual table, so it
    // is the first byte of `Present`; the detour takes the same three
    // arguments and returns an `HRESULT` in `eax`.
    let replacement: Present = present;
    let detour = unsafe {
        Detour::attach(
            "IDXGISwapChain::Present",
            found.present,
            Address::new(replacement as *const () as usize),
        )
    }
    .map_err(RenderError::Hook)?;

    ORIGINAL.store(detour.trampoline().get(), Ordering::Relaxed);

    // SAFETY: as above, for the neighbouring entry in the same table.
    let replacement: ResizeBuffers = resize_buffers;
    let resize = unsafe {
        Detour::attach(
            "IDXGISwapChain::ResizeBuffers",
            found.resize,
            Address::new(replacement as *const () as usize),
        )
    }
    .map_err(RenderError::Hook)?;

    ORIGINAL_RESIZE.store(resize.trampoline().get(), Ordering::Relaxed);
    info!(TARGET, "Present and ResizeBuffers hooked");

    // The third one is not about presenting at all: it is how the game's
    // command queue is caught, which a Direct3D 12 swap chain will not hand
    // over. Failing it is not fatal — the client falls back to the game's own
    // interface renderer — so it is reported and stepped over.
    let queue = match crate::queue::watch() {
        Ok(detour) => Some(detour),
        Err(reason) => {
            warn!(TARGET, "cannot watch for the command queue: {reason}");
            None
        }
    };

    Ok(PresentHook { detour, resize, queue, backend: Backend::Unknown })
}

/// Stops the detour forwarding, for a caller taking the hook down.
///
/// Deliberately does not clear the trampoline: while the detour is installed,
/// every `Present` the game makes arrives at this module, and the trampoline
/// is the only way onward.
pub fn shutting_down() {
    if FRAMES.load(Ordering::Relaxed) == 0 {
        warn!(TARGET, "the Present hook never fired; nothing was drawn through it");
    }

    // Before the detours come off, so no frame arrives while the graphics
    // objects are being torn down — and so the game gets its back buffers back
    // before the module that wrapped them stops existing.
    HANDLER.store(0, Ordering::Relaxed);
    if let Ok(mut held) = OVERLAY.lock() {
        *held = None;
    }

    crate::queue::shutting_down();
}
