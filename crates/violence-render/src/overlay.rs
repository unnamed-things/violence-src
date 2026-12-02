//! Drawing on the game's back buffer with the client's own graphics.
//!
//! The game presents from Direct3D 12, and Direct2D cannot address a Direct3D
//! 12 resource. The bridge is `D3D11On12`: a Direct3D 11 device built on top
//! of the game's own command queue, which can *wrap* a 12 resource and hand it
//! out as an 11 one. Direct2D is then pointed at the wrapper, and what it
//! draws lands in the frame the game is about to show.
//!
//! Each frame therefore goes: take the wrapped back buffer, draw, give it
//! back, flush. Skipping the give-back is not a leak but a deadlock — the
//! resource stays in a state the game's own renderer cannot use.
//!
//! # Coordinates
//!
//! Everything is drawn in the game's *interface units* rather than pixels,
//! with a scale transform doing the conversion. That is a deliberate choice
//! and not an accident of history: the modules were written against a screen
//! measured in those units, a person's GUI-scale setting is a statement about
//! how large they want interface text, and honouring it costs one matrix.
//! Geometry is scaled, not pixels, so nothing is blurred by it.

use core::cell::RefCell;

use violence_core::colour::Colour;
use violence_core::math::{Rect, Vec2};
use violence_sdk::render::{Renderer, TextStyle, Weight};
use windows::core::{Interface, Result as WindowsResult, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory1, ID2D1LinearGradientBrush,
    ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11DeviceContext, ID3D11Resource, D3D11_BIND_RENDER_TARGET,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
};
use windows::Win32::Graphics::Direct3D11on12::{
    D3D11On12CreateDevice, ID3D11On12Device, D3D11_RESOURCE_FLAGS,
};
use windows::Win32::Graphics::Direct3D12::{
    ID3D12CommandQueue, ID3D12Device, ID3D12Resource, D3D12_RESOURCE_STATE_PRESENT,
    D3D12_RESOURCE_STATE_RENDER_TARGET,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_MEASURING_MODE_NATURAL,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface, IDXGISwapChain3};

use crate::text::{self, Library, Metrics as TextMetrics};

/// The font size, in interface units, that a scale of one means.
///
/// The same number the game's own interface renderer was given, so a module
/// that looked right through one backend looks the same size through the
/// other.
const BASE_TEXT_SIZE: f32 = 10.0;

/// Direct2D measures in device-independent pixels at ninety-six to the inch,
/// and the client wants one unit to be one pixel before its own transform.
const DIPS_PER_INCH: f32 = 96.0;

/// The error for a call that reported success and produced nothing.
///
/// Every one of these is a interface that the runtime is contractually
/// required to hand back, so reaching this means something outside this code
/// is wrong — but it is still a `None` that has to be turned into an error
/// rather than unwrapped.
fn missing() -> windows::core::Error {
    windows::core::Error::new(
        windows::Win32::Foundation::E_FAIL,
        "a graphics call succeeded without producing an interface",
    )
}

/// A back buffer, wrapped so Direct2D can draw on it.
struct Target {
    /// Kept because releasing it is what hands the resource back to the game,
    /// and because it has to be dropped before the swap chain can resize.
    wrapped: ID3D11Resource,
    bitmap: ID2D1Bitmap1,
}

/// Everything needed to draw over one swap chain.
pub struct Overlay {
    /// The Direct3D 11 side of the bridge; flushing it is what submits.
    context: ID3D11DeviceContext,
    /// The bridge itself: it wraps and unwraps the game's back buffers.
    bridge: ID3D11On12Device,
    canvas: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    text: IDWriteFactory,
    /// The client's own typeface, or `None` if it could not be registered and
    /// the system's fonts are standing in.
    fonts: Option<Library>,
    /// Text formats already made, kept because making one is not free and the
    /// client asks for the same two or three sizes every frame.
    formats: RefCell<Vec<(FormatKey, IDWriteTextFormat)>>,
    /// Gradient brushes already made, keyed by the shading they describe.
    ///
    /// A gradient brush cannot have its stops changed once it is built, so the
    /// alternative is building one per call — and the menu asks for the same
    /// handful of shadings every frame.
    gradients: RefCell<Vec<(GradientKey, ID2D1LinearGradientBrush)>>,
    targets: Vec<Target>,
    /// The back buffer's size in pixels, to notice when it changes.
    pixels: Vec2,
}

// SAFETY: the graphics objects here have no thread affinity of their own, and
// the one that would — a single-threaded Direct2D factory — is only ever
// reached with the mutex the swap-chain module keeps this behind held. The
// type is `Send` so that it can live in that mutex; it is deliberately not
// `Sync`, because two threads drawing at once is exactly what must not happen.
unsafe impl Send for Overlay {}

impl core::fmt::Debug for Overlay {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // The graphics interfaces say nothing a person could read, so only the
        // two numbers that describe the surface are shown.
        formatter
            .debug_struct("Overlay")
            .field("pixels", &self.pixels)
            .field("buffers", &self.targets.len())
            .finish_non_exhaustive()
    }
}

impl Overlay {
    /// Builds everything needed to draw over `swapchain`.
    ///
    /// # Errors
    /// If the interop device, Direct2D, DirectWrite or any back buffer wrapper
    /// could not be created — all of which mean the client draws nothing
    /// rather than draws wrongly.
    /// `queue` must be the direct queue the game itself submits on. The
    /// bridge is built on it, and that is what orders the client's drawing
    /// against the game's own work instead of racing it.
    ///
    /// It is a parameter rather than something asked of the swap chain,
    /// because a Direct3D 12 swap chain will not say: `GetDevice` returns the
    /// device, and asking it for the queue fails with `E_NOINTERFACE`. It is
    /// caught in flight instead — see [`crate::queue`].
    pub fn create(swapchain: &IDXGISwapChain3, queue: &ID3D12CommandQueue) -> WindowsResult<Self> {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: the out parameter is a live local of the interface asked for.
        unsafe { queue.GetDevice(&raw mut device) }?;
        let device = device.ok_or_else(missing)?;

        let mut eleven = None;
        let mut context = None;
        let queues = [Some(queue.cast::<windows::core::IUnknown>()?)];

        // SAFETY: the queue belongs to the device above, and both out
        // parameters are live locals.
        unsafe {
            D3D11On12CreateDevice(
                &device,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT.0,
                None,
                Some(&queues),
                0,
                Some(&raw mut eleven),
                Some(&raw mut context),
                None,
            )
        }?;

        let eleven = eleven.ok_or_else(missing)?;
        let context = context.ok_or_else(missing)?;
        let bridge: ID3D11On12Device = eleven.cast()?;

        // SAFETY: a factory type and no options; the interface asked for is
        // what comes back.
        let factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }?;

        let surface_device: IDXGIDevice = eleven.cast()?;
        // SAFETY: the device came from the interop device this factory will
        // share resources with.
        let canvas = unsafe {
            factory
                .CreateDevice(&surface_device)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?
        };

        // SAFETY: an opaque brush colour, replaced before every use.
        let brush = unsafe {
            canvas.CreateSolidColorBrush(
                &D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 },
                None,
            )
        }?;

        // SAFETY: the shared factory is the one a client should ask for.
        let text: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }?;

        // Greyscale rather than ClearType. Subpixel antialiasing has to know
        // what is behind a glyph to blend into it, and an overlay drawn over a
        // frame it did not compose does not — coloured fringes on the text are
        // the giveaway. Greyscale is correct over anything.
        //
        // SAFETY: a live context, before any drawing has begun on it.
        unsafe { canvas.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE) };

        // A failure here is not fatal: the client falls back to whatever the
        // system substitutes, which is uglier rather than broken.
        let fonts = Library::install(&text).ok();

        let mut overlay = Self {
            context,
            bridge,
            canvas,
            brush,
            text,
            fonts,
            formats: RefCell::new(Vec::new()),
            gradients: RefCell::new(Vec::new()),
            targets: Vec::new(),
            pixels: Vec2::ZERO,
        };

        overlay.attach(swapchain)?;
        Ok(overlay)
    }

    /// Wraps every one of the swap chain's back buffers.
    fn attach(&mut self, swapchain: &IDXGISwapChain3) -> WindowsResult<()> {
        // SAFETY: a live swap chain, and the description is written into a
        // local the call fills in.
        let description = unsafe { swapchain.GetDesc1() }?;

        let flags = D3D11_RESOURCE_FLAGS {
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };

        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                // The swap chain's own format, not a guess at it. Direct2D
                // refuses a bitmap whose format disagrees with the surface
                // underneath, and a game is free to present in whatever it
                // likes — including the ten-bit formats a wide-gamut display
                // gets.
                format: description.Format,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: DIPS_PER_INCH,
            dpiY: DIPS_PER_INCH,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: core::mem::ManuallyDrop::new(None),
        };

        for index in 0..description.BufferCount {
            // SAFETY: the index is within the count the description gave.
            let back: ID3D12Resource = unsafe { swapchain.GetBuffer(index) }?;

            let mut wrapped: Option<ID3D11Resource> = None;
            // SAFETY: the resource belongs to the device the bridge was built
            // on, and the two states are the ones the game leaves a back
            // buffer in either side of a present.
            unsafe {
                self.bridge.CreateWrappedResource(
                    &back,
                    &raw const flags,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                    &raw mut wrapped,
                )
            }?;

            let wrapped = wrapped.ok_or_else(missing)?;
            let surface: IDXGISurface = wrapped.cast()?;

            // SAFETY: the surface is a render target of the format the
            // properties declare.
            let bitmap =
                unsafe { self.canvas.CreateBitmapFromDxgiSurface(&surface, Some(&raw const properties)) }?;

            self.targets.push(Target { wrapped, bitmap });
        }

        self.pixels = Vec2::new(description.Width as f32, description.Height as f32);
        Ok(())
    }

    /// The back buffer's size in pixels.
    pub const fn pixels(&self) -> Vec2 {
        self.pixels
    }

    /// Whether the swap chain still has the shape this was built for.
    pub fn fits(&self, swapchain: &IDXGISwapChain3) -> bool {
        // SAFETY: a live swap chain.
        let Ok(description) = (unsafe { swapchain.GetDesc1() }) else {
            return false;
        };

        self.pixels.x as u32 == description.Width
            && self.pixels.y as u32 == description.Height
            && self.targets.len() == description.BufferCount as usize
    }

    /// Lets go of every back buffer.
    ///
    /// Has to happen before the swap chain resizes: `ResizeBuffers` fails
    /// outright while anybody still holds a reference to a back buffer, and
    /// the client holding one would break the game's own window resizing
    /// rather than merely its own drawing.
    pub fn detach(&mut self) {
        self.targets.clear();
        self.pixels = Vec2::ZERO;

        // SAFETY: no arguments; this only discards deferred work.
        unsafe { self.context.ClearState() };
    }

    /// Draws one frame, in interface units.
    ///
    /// `units` is how large the screen is in the coordinates the caller wants
    /// to draw in; the difference between that and the real pixel size becomes
    /// the transform. Passing the pixel size draws in pixels.
    pub fn frame<R>(&self, swapchain: &IDXGISwapChain3, units: Vec2, draw: impl FnOnce(&mut Canvas<'_>) -> R) -> Option<R> {
        // SAFETY: a live swap chain of at least this many buffers.
        let index = unsafe { swapchain.GetCurrentBackBufferIndex() } as usize;
        let target = self.targets.get(index)?;

        let resources = [Some(target.wrapped.clone())];

        // SAFETY: the resources were made by this bridge. Every acquire is
        // matched by the release below, including on the path where drawing
        // itself fails.
        unsafe { self.bridge.AcquireWrappedResources(&resources) };

        let scale = if units.x > 0.0 { self.pixels.x / units.x } else { 1.0 };

        // SAFETY: the bitmap is a target created from this context's device,
        // and every call between begin and end belongs to the same context.
        let result = unsafe {
            self.canvas.SetTarget(&target.bitmap);
            self.canvas.SetTransform(&windows_numerics::Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: 0.0,
                M32: 0.0,
            });
            self.canvas.BeginDraw();

            let mut canvas = Canvas { overlay: self, viewport: units };
            let result = draw(&mut canvas);

            let _ = self.canvas.EndDraw(None, None);
            self.canvas.SetTarget(None);
            result
        };

        // SAFETY: matches the acquire above.
        unsafe {
            self.bridge.ReleaseWrappedResources(&resources);
            self.context.Flush();
        }

        Some(result)
    }

    /// A text format at `size` in `weight`, made once and kept.
    fn format(&self, size: f32, weight: Weight) -> Option<IDWriteTextFormat> {
        // Keyed in quarters of a unit: two sizes closer together than that are
        // the same size as far as anyone can see, and rounding keeps the cache
        // from growing once per distinct floating-point value.
        let key = FormatKey { quarters: (size * 4.0).round().max(1.0) as u32, weight };

        if let Some((_, format)) = self.formats.borrow().iter().find(|(cached, _)| *cached == key) {
            return Some(format.clone());
        }

        let family = text::wide(match weight {
            Weight::Regular => text::FAMILY_REGULAR,
            Weight::Bold => text::FAMILY_BOLD,
        });
        let locale = [0_u16];

        // The client's own collection when it registered, and the system's
        // otherwise — which is what `None` means to DirectWrite.
        let collection = self.fonts.as_ref().map(Library::collection);

        // SAFETY: both strings are null-terminated, the collection outlives
        // every format made from it because the overlay owns both, and the
        // enumerations are the documented defaults.
        let format = unsafe {
            self.text.CreateTextFormat(
                text::as_pcwstr(&family),
                collection,
                match weight {
                    Weight::Regular => DWRITE_FONT_WEIGHT_MEDIUM,
                    Weight::Bold => DWRITE_FONT_WEIGHT_BOLD,
                },
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                key.quarters as f32 / 4.0,
                PCWSTR(locale.as_ptr()),
            )
        }
        .ok()?;

        self.formats.borrow_mut().push((key, format.clone()));
        Some(format)
    }

    /// A laid-out string, which is the only way to know how wide it is.
    fn layout(&self, text: &str, size: f32, weight: Weight) -> Option<IDWriteTextLayout> {
        let format = self.format(size, weight)?;
        let wide: Vec<u16> = text.encode_utf16().collect();

        // SAFETY: the slice and the format are both live; the bounds are
        // deliberately unbounded so nothing wraps.
        unsafe { self.text.CreateTextLayout(&wide, &format, f32::MAX, f32::MAX) }.ok()
    }

    /// A vertical gradient brush from `top` to `bottom`, made once and kept.
    ///
    /// The ends' alphas ride on the brush's opacity rather than on its stops,
    /// and that is what lets a whole menu fade without inventing a brush per
    /// frame: a fade scales both alphas by the same amount, so the stops it
    /// asks for are the stops already in the cache.
    fn gradient(&self, top: Colour, bottom: Colour) -> Option<ID2D1LinearGradientBrush> {
        let peak = top.alpha.max(bottom.alpha);
        if peak <= 0.0 {
            return None;
        }

        let key = GradientKey::of(top, bottom, peak);
        if let Some((_, brush)) = self.gradients.borrow().iter().find(|(cached, _)| *cached == key) {
            // SAFETY: a brush this overlay made, used on the context that made
            // it and only between that context's begin and end.
            unsafe { brush.SetOpacity(peak) };
            return Some(brush.clone());
        }

        let stop = |colour: Colour, position: f32| D2D1_GRADIENT_STOP {
            position,
            color: D2D1_COLOR_F {
                r: colour.red,
                g: colour.green,
                b: colour.blue,
                a: colour.alpha / peak,
            },
        };
        let stops = [stop(top, 0.0), stop(bottom, 1.0)];

        // The two points are set per draw, so any starting pair will do.
        let properties = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: windows_numerics::Vector2 { X: 0.0, Y: 0.0 },
            endPoint: windows_numerics::Vector2 { X: 0.0, Y: 1.0 },
        };

        // SAFETY: the stops are a live slice, and the collection goes straight
        // into a brush made by the same context.
        // Through the base render target on purpose: the device context adds
        // an overload of the same name that asks for colour spaces and buffer
        // precisions this has no opinion about.
        let target: &ID2D1RenderTarget = &self.canvas;

        let brush = unsafe {
            let collection = target
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .ok()?;
            target.CreateLinearGradientBrush(&raw const properties, None, &collection).ok()?
        };

        // SAFETY: as above.
        unsafe { brush.SetOpacity(peak) };
        self.gradients.borrow_mut().push((key, brush.clone()));
        Some(brush)
    }
}

/// What tells one cached text format from another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FormatKey {
    /// The size, in quarters of an interface unit.
    quarters: u32,
    weight: Weight,
}

/// What tells one cached gradient brush from another.
///
/// Channels are quantised to bytes, which is the precision they were almost
/// certainly written in and finer than anything a person can see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GradientKey {
    top: u32,
    bottom: u32,
}

impl GradientKey {
    fn of(top: Colour, bottom: Colour, peak: f32) -> Self {
        let pack = |colour: Colour| {
            let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u32;
            (byte(colour.red) << 24)
                | (byte(colour.green) << 16)
                | (byte(colour.blue) << 8)
                | byte(colour.alpha / peak)
        };
        Self { top: pack(top), bottom: pack(bottom) }
    }
}

/// The frame being drawn, as a [`Renderer`].
///
/// Made once per frame and thrown away, because it borrows the overlay for
/// exactly as long as Direct2D is between `BeginDraw` and `EndDraw`.
pub struct Canvas<'a> {
    overlay: &'a Overlay,
    viewport: Vec2,
}

impl core::fmt::Debug for Canvas<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.debug_struct("Canvas").field("viewport", &self.viewport).finish()
    }
}

impl Canvas<'_> {
    /// Points the shared brush at a colour.
    fn tint(&self, colour: Colour) {
        // SAFETY: the brush belongs to the context being drawn with.
        unsafe {
            self.overlay.brush.SetColor(&D2D1_COLOR_F {
                r: colour.red,
                g: colour.green,
                b: colour.blue,
                a: colour.alpha,
            });
        }
    }
}

impl Renderer for Canvas<'_> {
    fn viewport(&self) -> Vec2 {
        self.viewport
    }

    fn fill(&mut self, area: Rect, colour: Colour) {
        if !colour.is_visible() {
            return;
        }

        self.tint(colour);

        // SAFETY: inside the context's own begin/end pair, with a brush it
        // made itself.
        unsafe {
            self.overlay.canvas.FillRectangle(
                &D2D_RECT_F {
                    left: area.left,
                    top: area.top,
                    right: area.right,
                    bottom: area.bottom,
                },
                &self.overlay.brush,
            );
        }
    }

    fn fill_rounded(&mut self, area: Rect, radius: f32, colour: Colour) {
        if !colour.is_visible() {
            return;
        }

        self.tint(colour);

        // A radius no smaller than this is invisible, and a radius as large as
        // half a side is the largest that still means anything — Direct2D would
        // clamp it anyway, so the geometry is cheap enough to settle first.
        let radius = radius.clamp(0.0, area.width().min(area.height()) * 0.5);

        // SAFETY: inside the context's own begin/end pair, with a brush it
        // made itself.
        unsafe {
            self.overlay.canvas.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: area.left,
                        top: area.top,
                        right: area.right,
                        bottom: area.bottom,
                    },
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.overlay.brush,
            );
        }
    }

    fn fill_rounded_gradient(&mut self, area: Rect, radius: f32, top: Colour, bottom: Colour) {
        let Some(brush) = self.overlay.gradient(top, bottom) else {
            return;
        };

        let radius = radius.clamp(0.0, area.width().min(area.height()) * 0.5);

        // SAFETY: inside the context's own begin/end pair, with a brush the
        // same context made. The two points are the rectangle's own top and
        // bottom, which is what makes the shading vertical and exactly as tall
        // as the shape it fills.
        unsafe {
            brush.SetStartPoint(windows_numerics::Vector2 { X: area.left, Y: area.top });
            brush.SetEndPoint(windows_numerics::Vector2 { X: area.left, Y: area.bottom });
            self.overlay.canvas.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: area.left,
                        top: area.top,
                        right: area.right,
                        bottom: area.bottom,
                    },
                    radiusX: radius,
                    radiusY: radius,
                },
                &brush,
            );
        }
    }

    fn outline_rounded(&mut self, area: Rect, radius: f32, colour: Colour, thickness: f32) {
        if !colour.is_visible() || thickness <= 0.0 {
            return;
        }

        self.tint(colour);

        // Direct2D centres a stroke on the path it is given, so the rectangle
        // is pulled in by half the width — otherwise the outer half of the
        // line falls outside the shape it is meant to be the edge of.
        let inset = area.expanded(-thickness * 0.5);
        let radius = (radius - thickness * 0.5)
            .clamp(0.0, inset.width().min(inset.height()) * 0.5);

        // SAFETY: inside the context's own begin/end pair, with a brush it
        // made itself; the default stroke style is what `None` asks for.
        unsafe {
            self.overlay.canvas.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: inset.left,
                        top: inset.top,
                        right: inset.right,
                        bottom: inset.bottom,
                    },
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.overlay.brush,
                thickness,
                None,
            );
        }
    }

    fn push_clip(&mut self, area: Rect) {
        // SAFETY: inside the context's own begin/end pair. Aliased mode so the
        // clip lands on whole pixels — an antialiased clip edge under a
        // scrolling list produces a faint seam that moves with the content.
        unsafe {
            self.overlay.canvas.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: area.left,
                    top: area.top,
                    right: area.right,
                    bottom: area.bottom,
                },
                D2D1_ANTIALIAS_MODE_ALIASED,
            );
        }
    }

    fn pop_clip(&mut self) {
        // SAFETY: matches a push made on the same context in the same frame.
        unsafe { self.overlay.canvas.PopAxisAlignedClip() };
    }

    fn text(&mut self, position: Vec2, text: &str, style: TextStyle) {
        if text.is_empty() || !style.colour.is_visible() {
            return;
        }

        let size = BASE_TEXT_SIZE * style.scale;
        let Some(layout) = self.overlay.layout(text, size, style.weight) else {
            return;
        };

        let width = TextMetrics::of(&layout).map_or(0.0, |metrics| metrics.width);
        let left = position.x + style.alignment.offset(width);

        // The drop shadow the game's own text has, drawn first so the text
        // sits on top of it. One unit, scaled, which is what the game uses.
        if style.shadow {
            self.tint(Colour::new(0.0, 0.0, 0.0, style.colour.alpha * 0.7));
            // SAFETY: as below.
            unsafe {
                self.overlay.canvas.DrawTextLayout(
                    windows_numerics::Vector2 { X: left + style.scale, Y: position.y + style.scale },
                    &layout,
                    &self.overlay.brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }

        self.tint(style.colour);

        // SAFETY: inside the context's own begin/end pair, with a layout and a
        // brush both made by this overlay.
        unsafe {
            self.overlay.canvas.DrawTextLayout(
                windows_numerics::Vector2 { X: left, Y: position.y },
                &layout,
                &self.overlay.brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }

    fn measure(&self, text: &str, scale: f32) -> f32 {
        // The real width, from the font itself. This is the whole reason for
        // having a renderer of the client's own: the game's interface renderer
        // offers no way to ask, so laying anything out against it was an
        // estimate that could only ever be approximately right.
        self.overlay
            .layout(text, BASE_TEXT_SIZE * scale, Weight::Regular)
            .and_then(|layout| TextMetrics::of(&layout))
            .map_or(0.0, |metrics| metrics.width)
    }

    fn line_height(&self, scale: f32) -> f32 {
        self.overlay
            .layout("Ag", BASE_TEXT_SIZE * scale, Weight::Regular)
            .and_then(|layout| TextMetrics::of(&layout))
            .map_or(BASE_TEXT_SIZE * scale, |metrics| metrics.height)
    }
}

/// Kept out of `Renderer`'s way: the measuring mode is a Direct2D concept and
/// has no business in the trait.
const _: windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE =
    DWRITE_MEASURING_MODE_NATURAL;
