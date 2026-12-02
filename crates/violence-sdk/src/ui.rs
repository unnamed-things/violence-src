//! Drawing through the game's own user-interface renderer.
//!
//! Once a frame the game calls `ScreenView::setupAndRender` and hands it a
//! `MinecraftUIRenderContext`. That object is the client's drawing surface —
//! no swap chain to hook, no second renderer to keep in step with the window,
//! and the result looks like part of the game because it is.
//!
//! *When* to draw through it is the whole of the difficulty. The name is
//! literal: the call sets the screen up and only then renders it, so anything
//! drawn beforehand goes into a context that is not yet configured and
//! reaches nobody. The client therefore lets the original run first and draws
//! on the way out, which also puts its output above the screen's own — where
//! a heads-up display belongs.
//!
//! That leaves the two drawing calls behaving differently, and the difference
//! matters. Filling a rectangle submits its quad on the spot, so it needs
//! nothing afterwards. Drawing a string only appends to a batch, and the game
//! emptied that batch on its way out — so the client flushes it itself, once
//! per frame, and only when it actually queued something. [`UiRenderer::finish`]
//! is that flush, and skipping it means text that is composed perfectly and
//! never seen.
//!
//! None of the three calls has an address worth recording: the context arrives
//! at run time and its class leaves no name in the binary, so all three are
//! reached through the live object's own virtual table, by an index the
//! profile states.
//!
//! Everything below the [`UiRenderer`] is the C++ side of that boundary —
//! argument layouts the game reads directly, so they are transcribed, not
//! designed.

use core::ffi::c_void;

use violence_core::colour::Colour;
use violence_core::math::{Rect, Vec2};
use violence_memory::{Address, VirtualTable};
use violence_symbols::catalogue::vidx;
use violence_symbols::{SymbolTable, VirtualSymbol};

use crate::render::{Renderer, TextStyle};
use crate::string::GameString;

/// The game's `RectangleArea`.
///
/// The field order is the game's, and it is not the obvious one: `right`
/// comes second, not third. Writing it out in the game's order rather than
/// converting at the call site is what keeps that fact in one place.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct RectangleArea {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

impl From<Rect> for RectangleArea {
    fn from(area: Rect) -> Self {
        Self { left: area.left, right: area.right, top: area.top, bottom: area.bottom }
    }
}

/// The game's `mce::Color`: four floats, in the order the name suggests.
///
/// Its own alpha is ignored by both calls below — each takes alpha as a
/// separate argument and overwrites this field with it — but the game reads
/// sixteen bytes regardless, so all four are here.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct GameColour {
    red: f32,
    green: f32,
    blue: f32,
    alpha: f32,
}

impl From<Colour> for GameColour {
    fn from(colour: Colour) -> Self {
        Self { red: colour.red, green: colour.green, blue: colour.blue, alpha: colour.alpha }
    }
}

/// The game's `TextMeasureData`: how the text should be laid out.
///
/// The four leading fields are the ones the game pulls apart at the call site,
/// which is how their offsets are known — the shared worker is handed `+0`,
/// `+4`, `+8` and `+9` as four separate arguments.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct TextMeasureData {
    /// Em size. Ten is what the game's own debug text uses.
    size: f32,
    line_padding: f32,
    shadow: u8,
    /// Whether `§` sequences colour the text rather than being drawn.
    colour_codes: u8,
    hide_hyphen: u8,
}

/// The game's `CaretMeasureData`: where a text cursor sits.
///
/// Meaningless for text nobody is editing, but the call takes it, so the
/// no-caret value is spelled out rather than left to a zeroed block: position
/// `-1` is "nowhere", which is what the game's own callers pass.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CaretMeasureData {
    position: i32,
    single_line: u8,
}

impl CaretMeasureData {
    /// No caret at all.
    const NONE: Self = Self { position: -1, single_line: 1 };
}

/// The game's `ui::TextAlignment`.
///
/// Only `Left` is ever passed. The client aligns text itself, by shifting the
/// rectangle, so that every backend places a string the same way and a module
/// sees no difference between drawing through the game and drawing through
/// nothing.
const ALIGN_LEFT: i32 = 0;

/// What the game's text size means for [`TextStyle::scale`] of one.
///
/// A multiplier on the vanilla font, not a height in anything — which was
/// worth getting wrong once to learn. Ten produced text ten times the size of
/// the game's own, overflowing everything laid out around it.
///
/// One, therefore, is text the same size as the rest of the interface, and a
/// module's `scale` multiplies it from there. A shipping client passes twice
/// this for its own heads-up display, which is the corroboration that the
/// quantity is a multiplier near one rather than a measurement near ten.
const BASE_TEXT_SIZE: f32 = 1.0;

/// Height of one line of text at [`BASE_TEXT_SIZE`], in interface units.
///
/// The vanilla font is eight units tall and sits on a ten-unit line, which is
/// the same arithmetic the game's own interface is laid out with — interface
/// units and the font's design pixels are the same thing.
const BASE_LINE_HEIGHT: f32 = 10.0;

/// Advance of one character at [`BASE_TEXT_SIZE`], in interface units.
///
/// The vanilla font is variable-width but very nearly six units per character.
/// This is an estimate and is documented as one: measuring properly means
/// calling `Font::getLineLength`, which needs a `Font` this call deliberately
/// does not have. It is used only for alignment and for laying panels out, so
/// being a little wide costs a little padding and nothing else.
const BASE_CHARACTER_WIDTH: f32 = 6.0;

/// `void MinecraftUIRenderContext::fillRectangle(RectangleArea const&,
/// mce::Color const&, float alpha)`.
///
/// The alpha is a fourth argument and so travels in `xmm3`, which is what the
/// game's own prologue saves off before it touches anything else.
type FillRectangle =
    unsafe extern "system" fn(*mut c_void, *const RectangleArea, *const GameColour, f32);

/// `void MinecraftUIRenderContext::drawDebugText(RectangleArea const&,
/// std::string const&, mce::Color const&, float alpha, ui::TextAlignment,
/// TextMeasureData const&, CaretMeasureData const&)`.
///
/// Eight arguments including `this`, so the last four go on the stack — which
/// is exactly what the `system` convention does with them.
type DrawText = unsafe extern "system" fn(
    *mut c_void,
    *const RectangleArea,
    *const c_void,
    *const GameColour,
    f32,
    i32,
    *const TextMeasureData,
    *const CaretMeasureData,
);

/// `void MinecraftUIRenderContext::flushText(float deltaTime,
/// std::optional<float> obfuscateSwitchTime)`.
///
/// The optional is eight bytes and trivially copyable, so it travels whole in
/// an integer register rather than by address — which is why it is spelled as
/// a `u64` here, and why the game's own prologue spills it straight from `r8`.
/// Zero is `nullopt`: the payload is unread while the flag byte beside it is
/// clear.
type FlushText = unsafe extern "system" fn(*mut c_void, f32, u64);

/// `std::optional<float>` holding nothing.
const NO_OBFUSCATION: u64 = 0;

/// A borrowed view over a live `MinecraftUIRenderContext`.
///
/// Valid only for the call that produced it. The game owns the object, reuses
/// it and flushes it when `setupAndRender` returns, so keeping one past the
/// end of that call would be drawing into a batch nobody is going to submit —
/// which is why this borrows the symbol table rather than owning anything.
#[derive(Debug, Clone, Copy)]
pub struct UiRenderContext<'a> {
    address: Address,
    symbols: &'a SymbolTable,
}

impl<'a> UiRenderContext<'a> {
    /// Wraps the pointer the render hook was handed.
    ///
    /// # Safety
    /// `address` must be the `MinecraftUIRenderContext` the game passed to
    /// `ScreenView::setupAndRender`, and this must not outlive that call.
    pub const unsafe fn new(address: Address, symbols: &'a SymbolTable) -> Self {
        Self { address, symbols }
    }

    pub const fn address(self) -> Address {
        self.address
    }

    /// Whether every call this renderer makes resolved for this build.
    ///
    /// All or nothing on purpose: a renderer that can fill but not write, or
    /// that can write but not flush what it wrote, produces something worse
    /// than nothing on screen.
    pub fn is_usable(self) -> bool {
        const NEEDED: &[VirtualSymbol] = &[
            vidx::MINECRAFT_UIRENDER_CONTEXT_FILL_RECTANGLE,
            vidx::MINECRAFT_UIRENDER_CONTEXT_DRAW_DEBUG_TEXT,
            vidx::MINECRAFT_UIRENDER_CONTEXT_FLUSH_TEXT,
        ];

        !self.address.is_null() && NEEDED.iter().all(|&call| self.entry(call).is_some())
    }

    /// Fills a rectangle.
    ///
    /// # Safety
    /// Must run on the game thread, inside the call this context came from.
    unsafe fn fill(self, area: Rect, colour: Colour) {
        let Some(function) =
            self.entry(vidx::MINECRAFT_UIRENDER_CONTEXT_FILL_RECTANGLE)
        else {
            return;
        };

        let area = RectangleArea::from(area);
        let tint = GameColour::from(colour);

        // SAFETY: the slot index came from the profile for this build and the
        // signature is the one the game's own code reveals. The two pointers
        // are to locals that outlive the call, which is all a `const&` needs.
        unsafe {
            let fill: FillRectangle = core::mem::transmute(function.get());
            fill(self.address.as_mut_ptr(), &raw const area, &raw const tint, colour.alpha);
        }
    }

    /// Draws a string inside a rectangle.
    ///
    /// # Safety
    /// Must run on the game thread, inside the call this context came from.
    unsafe fn draw_text(self, area: Rect, text: &str, style: TextStyle) {
        let Some(function) =
            self.entry(vidx::MINECRAFT_UIRENDER_CONTEXT_DRAW_DEBUG_TEXT)
        else {
            return;
        };

        let area = RectangleArea::from(area);
        let tint = GameColour::from(style.colour);
        let text = GameString::new(text);
        let measure = TextMeasureData {
            size: BASE_TEXT_SIZE * style.scale,
            line_padding: 0.0,
            shadow: u8::from(style.shadow),
            colour_codes: 1,
            hide_hyphen: 0,
        };
        let caret = CaretMeasureData::NONE;

        // SAFETY: as above. `GameString` lays out an MSVC `std::string` and is
        // passed by reference, which is what the parameter is; it outlives the
        // call and frees its own buffer afterwards.
        unsafe {
            let draw: DrawText = core::mem::transmute(function.get());
            draw(
                self.address.as_mut_ptr(),
                &raw const area,
                text.as_ptr(),
                &raw const tint,
                style.colour.alpha,
                ALIGN_LEFT,
                &raw const measure,
                &raw const caret,
            );
        }
    }

    /// Submits the glyphs queued by [`Self::draw_text`].
    ///
    /// The delta is what the game animates obfuscated text with; zero means no
    /// time has passed, which is right for a flush the game did not ask for
    /// and leaves the scrambling to the game's own passes.
    ///
    /// # Safety
    /// Must run on the game thread, inside the call this context came from.
    unsafe fn flush_text(self) {
        let Some(function) = self.entry(vidx::MINECRAFT_UIRENDER_CONTEXT_FLUSH_TEXT) else {
            return;
        };

        // SAFETY: as in the drawing calls above.
        unsafe {
            let flush: FlushText = core::mem::transmute(function.get());
            flush(self.address.as_mut_ptr(), 0.0, NO_OBFUSCATION);
        }
    }

    /// The function in a virtual slot, if the slot index resolved and the
    /// object has a table at all.
    fn entry(self, symbol: VirtualSymbol) -> Option<Address> {
        if self.address.is_null() {
            return None;
        }

        let index = self.symbols.virtual_index(symbol)?;

        // SAFETY: the address is a live polymorphic object per this type's
        // contract, so its first field is its table.
        let table = unsafe { VirtualTable::of(self.address) };
        if table.is_null() {
            return None;
        }

        // SAFETY: the index came from a profile describing this build's table.
        let entry = unsafe { table.entry(index) };
        (!entry.is_null()).then_some(entry)
    }
}

/// The [`Renderer`] the client draws through while the game is rendering.
///
/// Screen-space, origin at the top left, in the game's own interface units —
/// the ones a `RectangleArea` is measured in, which are window pixels divided
/// by the GUI scale. That relationship is not inferred: a shipping client
/// divides its pixel coordinates through by the GUI scale on its way into a
/// `RectangleArea`, which only makes sense if the rectangle is measured in
/// the scaled space. The viewport is supplied rather than discovered, because
/// the two numbers it is computed from live on the `GuiData` the client
/// already walks to.
#[derive(Debug)]
pub struct UiRenderer<'a> {
    context: UiRenderContext<'a>,
    viewport: Vec2,
    /// Whether anything was written, and so whether there is a batch to flush.
    text_queued: bool,
}

impl<'a> UiRenderer<'a> {
    /// Draws through `context` onto a surface of `viewport` interface units.
    pub const fn new(context: UiRenderContext<'a>, viewport: Vec2) -> Self {
        Self { context, viewport, text_queued: false }
    }

    /// The context being drawn through, for a caller that needs to report it.
    pub const fn context(&self) -> UiRenderContext<'a> {
        self.context
    }

    /// Submits whatever was drawn that the game will not submit by itself.
    ///
    /// Has to be called once the frame's drawing is done, or the text goes
    /// nowhere. Not a `Drop`, because it calls into the game, and a call into
    /// the game happening implicitly at the end of a scope is exactly the kind
    /// of thing that should be written down at the place it happens.
    ///
    /// # Safety
    /// Must run on the game thread, inside the call the context came from.
    pub unsafe fn finish(&mut self) {
        if !self.text_queued {
            return;
        }

        self.text_queued = false;

        // SAFETY: delegated to this method's own contract.
        unsafe { self.context.flush_text() };
    }
}

impl Renderer for UiRenderer<'_> {
    fn viewport(&self) -> Vec2 {
        self.viewport
    }

    fn fill(&mut self, area: Rect, colour: Colour) {
        if !colour.is_visible() {
            return;
        }

        // SAFETY: a `UiRenderer` only exists for the duration of the render
        // hook, which is on the game thread inside the call the context came
        // from.
        unsafe { self.context.fill(area, colour) };
    }

    fn text(&mut self, position: Vec2, text: &str, style: TextStyle) {
        if text.is_empty() || !style.colour.is_visible() {
            return;
        }

        // The game aligns text within the rectangle it is given, but only
        // `Left` is asked for: aligning here means every backend puts a string
        // in the same place, and that the width used is the one `measure`
        // reports rather than one only the game knows.
        let width = self.measure(text, style.scale);
        let left = position.x + style.alignment.offset(width);
        let area = Rect::new(left, position.y, left + width, position.y + self.line_height(style.scale));

        // SAFETY: as in `fill`.
        unsafe { self.context.draw_text(area, text, style) };
        self.text_queued = true;
    }

    fn measure(&self, text: &str, scale: f32) -> f32 {
        text.chars().count() as f32 * BASE_CHARACTER_WIDTH * scale
    }

    fn line_height(&self, scale: f32) -> f32 {
        BASE_LINE_HEIGHT * scale
    }

    fn composites_once(&self) -> bool {
        // The game calls `setupAndRender` once per screen layer, and this
        // renderer draws inside each of those calls. Everything it is asked
        // to draw therefore lands two or three times a frame.
        false
    }
}

/// The interface-space size of a window, from the two numbers the game keeps.
///
/// A `RectangleArea` is measured in interface units, not pixels: the game
/// divides the window through by the GUI scale the user picked, so a scale of
/// three makes a 1920-wide window 640 units across. Returning `None` when the
/// scale is not positive keeps a wrong or unresolved offset from turning into
/// an infinite viewport that every layout then divides by.
pub fn interface_size(screen_size: Vec2, gui_scale: f32) -> Option<Vec2> {
    (gui_scale > 0.0).then(|| Vec2::new(screen_size.x / gui_scale, screen_size.y / gui_scale))
}

#[cfg(test)]
mod tests {
    use violence_core::version::Version;

    use super::*;

    #[test]
    fn a_null_context_draws_nothing() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));

        // SAFETY: a null context is exactly what this is meant to survive; no
        // call is made through it.
        let context = unsafe { UiRenderContext::new(Address::NULL, &symbols) };
        assert!(!context.is_usable());

        let mut renderer = UiRenderer::new(context, Vec2::new(640.0, 360.0));
        renderer.fill(Rect::new(0.0, 0.0, 10.0, 10.0), Colour::WHITE);
        renderer.text(Vec2::new(2.0, 2.0), "violence", TextStyle::default());
    }

    #[test]
    fn the_rectangle_keeps_the_games_field_order() {
        let area = RectangleArea::from(Rect::new(1.0, 2.0, 3.0, 4.0));

        // `Rect` is left, top, right, bottom; the game's is left, right, top,
        // bottom. Getting this wrong draws a rectangle that is still a
        // rectangle, which is why it is asserted rather than eyeballed.
        assert_eq!(area.left.to_bits(), 1.0_f32.to_bits());
        assert_eq!(area.right.to_bits(), 3.0_f32.to_bits());
        assert_eq!(area.top.to_bits(), 2.0_f32.to_bits());
        assert_eq!(area.bottom.to_bits(), 4.0_f32.to_bits());
    }

    #[test]
    fn the_argument_layouts_are_the_sizes_the_game_reads() {
        // Each of these is what the game's own code indexes: the four floats
        // of a rectangle and a colour, and the `+0 +4 +8 +9` the text worker
        // is handed one field at a time.
        assert_eq!(core::mem::size_of::<RectangleArea>(), 16);
        assert_eq!(core::mem::size_of::<GameColour>(), 16);
        assert_eq!(core::mem::offset_of!(TextMeasureData, size), 0);
        assert_eq!(core::mem::offset_of!(TextMeasureData, line_padding), 4);
        assert_eq!(core::mem::offset_of!(TextMeasureData, shadow), 8);
        assert_eq!(core::mem::offset_of!(TextMeasureData, colour_codes), 9);
        assert_eq!(core::mem::offset_of!(CaretMeasureData, position), 0);
        assert_eq!(core::mem::offset_of!(CaretMeasureData, single_line), 4);
    }

    #[test]
    fn interface_size_divides_the_window_by_the_scale() {
        let size = interface_size(Vec2::new(1920.0, 1080.0), 3.0).expect("a positive scale");

        assert_eq!(size.x.to_bits(), 640.0_f32.to_bits());
        assert_eq!(size.y.to_bits(), 360.0_f32.to_bits());
    }

    #[test]
    fn an_impossible_scale_yields_no_viewport() {
        assert!(interface_size(Vec2::new(1920.0, 1080.0), 0.0).is_none());
        assert!(interface_size(Vec2::new(1920.0, 1080.0), -1.0).is_none());
        assert!(interface_size(Vec2::new(1920.0, 1080.0), f32::NAN).is_none());
    }

    #[test]
    fn a_scale_of_one_is_the_size_of_the_games_own_text() {
        // The one number that has to stay near one rather than near ten. At
        // ten it renders at ten times the interface's own size and overruns
        // everything laid out around it, which is a mistake that costs an
        // injection to notice and a constant to fix.
        const { assert!(BASE_TEXT_SIZE > 0.0 && BASE_TEXT_SIZE <= 2.0) };

        // And the two it is laid out against are in interface units, where
        // the vanilla font is eight tall on a ten-unit line.
        const { assert!(BASE_CHARACTER_WIDTH < BASE_LINE_HEIGHT) };
    }

    #[test]
    fn text_measures_wider_as_it_scales() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        // SAFETY: no call is made through a null context.
        let context = unsafe { UiRenderContext::new(Address::NULL, &symbols) };
        let renderer = UiRenderer::new(context, Vec2::new(640.0, 360.0));

        assert!(renderer.measure("violence", 2.0) > renderer.measure("violence", 1.0));
        assert!(renderer.line_height(2.0) > renderer.line_height(1.0));
    }
}
