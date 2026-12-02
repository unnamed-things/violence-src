//! The drawing surface modules see.
//!
//! Modules draw through the [`Renderer`] trait and never touch the game's
//! renderer directly. That keeps a HUD module free of version-specific
//! rendering details, and means the backend can be swapped — today the game's
//! own UI context, tomorrow an overlay — without touching a single module.

use violence_core::colour::Colour;
use violence_core::math::{Rect, Vec2};

/// Where text sits relative to the position it is drawn at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Alignment {
    #[default]
    Left,
    Centre,
    Right,
}

impl Alignment {
    /// Shifts an x coordinate so `width` pixels of text land as intended.
    pub fn offset(self, width: f32) -> f32 {
        match self {
            Self::Left => 0.0,
            Self::Centre => -width * 0.5,
            Self::Right => -width,
        }
    }
}

/// How heavy a piece of text is drawn.
///
/// Two weights and no more. A menu needs one voice for names and one for the
/// things around them; anything finer is a font's problem, not an interface's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Weight {
    #[default]
    Regular,
    Bold,
}

/// How a piece of text should look.
#[derive(Debug, Clone, Copy)]
pub struct TextStyle {
    pub colour: Colour,
    pub scale: f32,
    pub alignment: Alignment,
    /// Whether to draw the one-pixel drop shadow Minecraft text normally has.
    pub shadow: bool,
    pub weight: Weight,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            colour: Colour::WHITE,
            scale: 1.0,
            alignment: Alignment::Left,
            shadow: true,
            weight: Weight::Regular,
        }
    }
}

impl TextStyle {
    #[must_use]
    pub fn coloured(colour: Colour) -> Self {
        Self { colour, ..Self::default() }
    }

    #[must_use]
    pub fn with_scale(self, scale: f32) -> Self {
        Self { scale, ..self }
    }

    #[must_use]
    pub fn aligned(self, alignment: Alignment) -> Self {
        Self { alignment, ..self }
    }

    #[must_use]
    pub fn without_shadow(self) -> Self {
        Self { shadow: false, ..self }
    }

    #[must_use]
    pub fn bold(self) -> Self {
        Self { weight: Weight::Bold, ..self }
    }
}

/// Screen-space drawing, in pixels, with the origin at the top left.
///
/// Every method is infallible from the caller's point of view: a backend that
/// cannot draw does nothing. A module should never have to check whether the
/// screen exists before deciding what to say.
pub trait Renderer {
    /// The size of the drawable area, in the same pixels the methods take.
    fn viewport(&self) -> Vec2;

    /// Fills a rectangle.
    fn fill(&mut self, area: Rect, colour: Colour);

    /// Fills a rectangle with its corners rounded to `radius`.
    ///
    /// A backend without rounded rectangles falls back to a plain fill — a
    /// sharp corner where a curve was asked for is a small loss, and worth it
    /// to keep every implementer compiling without opting into anything.
    fn fill_rounded(&mut self, area: Rect, _radius: f32, colour: Colour) {
        self.fill(area, colour);
    }

    /// Fills a rounded rectangle shading from `top` to `bottom`.
    ///
    /// The one thing a flat interface cannot fake convincingly, so it is asked
    /// for rather than approximated: a backend without gradients meets the
    /// contract with the average of the two, which is the colour the middle of
    /// the real thing would have been.
    fn fill_rounded_gradient(&mut self, area: Rect, radius: f32, top: Colour, bottom: Colour) {
        self.fill_rounded(area, radius, top.lerp(bottom, 0.5));
    }

    /// Draws a one-pixel outline just inside `area`.
    fn outline(&mut self, area: Rect, colour: Colour, thickness: f32) {
        let Rect { left, top, right, bottom } = area;

        self.fill(Rect::new(left, top, right, top + thickness), colour);
        self.fill(Rect::new(left, bottom - thickness, right, bottom), colour);
        self.fill(Rect::new(left, top, left + thickness, bottom), colour);
        self.fill(Rect::new(right - thickness, top, right, bottom), colour);
    }

    /// Draws an outline just inside `area`, with its corners rounded.
    ///
    /// A backend that can only fill meets the contract with four straight
    /// edges: the corners are wrong, but the alternative — filling the shape
    /// in the border colour and covering the middle back over — cannot work at
    /// all over a ground that is shaded or translucent, because there is no
    /// single colour to cover it with.
    fn outline_rounded(&mut self, area: Rect, _radius: f32, colour: Colour, thickness: f32) {
        self.outline(area, colour, thickness);
    }

    /// Confines drawing to `area` until the matching [`Renderer::pop_clip`].
    ///
    /// A backend without clipping ignores it, and the caller gets a list that
    /// spills past the edge it is scrolling inside — visibly wrong, but no
    /// worse than the alternative of every implementer having to grow a
    /// clipping stack before it can draw a rectangle.
    ///
    /// Calls nest, and every push must be matched.
    fn push_clip(&mut self, _area: Rect) {}

    /// Lifts the innermost clip.
    fn pop_clip(&mut self) {}

    /// Draws text with its baseline at `position`.
    fn text(&mut self, position: Vec2, text: &str, style: TextStyle);

    /// The width `text` would occupy at `scale`.
    fn measure(&self, text: &str, scale: f32) -> f32;

    /// The height of one line of text at `scale`.
    fn line_height(&self, scale: f32) -> f32;

    /// Whether one call to a drawing method lands on screen exactly once.
    ///
    /// True for anything sane, and false for one real backend: the game's own
    /// interface renderer is invoked once per screen layer, so a frame's worth
    /// of drawing happens two or three times over. Opaque things do not care
    /// — the same colour laid down twice is the same colour — but anything
    /// translucent compounds, and a veil applied three times is a wall.
    ///
    /// Only a caller dimming the whole screen has any business asking.
    fn composites_once(&self) -> bool {
        true
    }
}

/// A renderer that draws nothing.
///
/// Used when the render symbols did not resolve on this build: modules keep
/// running and keep their state, they simply produce no pixels.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullRenderer {
    viewport: Vec2,
}

impl NullRenderer {
    pub fn new(viewport: Vec2) -> Self {
        Self { viewport }
    }
}

impl Renderer for NullRenderer {
    fn viewport(&self) -> Vec2 {
        self.viewport
    }

    fn fill(&mut self, _area: Rect, _colour: Colour) {}

    fn text(&mut self, _position: Vec2, _text: &str, _style: TextStyle) {}

    fn measure(&self, text: &str, scale: f32) -> f32 {
        // The vanilla font is six pixels per character at scale one, which is
        // close enough for layout to stay sane without a real font.
        text.chars().count() as f32 * 6.0 * scale
    }

    fn line_height(&self, scale: f32) -> f32 {
        10.0 * scale
    }
}

#[cfg(test)]
// Alignment offsets and style values are exact by construction, so exact
// comparison is the assertion rather than an accident of floating point.
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    /// Records what it was asked to draw, so layout logic can be tested
    /// without a game.
    #[derive(Default)]
    struct Recorder {
        fills: Vec<(Rect, Colour)>,
    }

    impl Renderer for Recorder {
        fn viewport(&self) -> Vec2 {
            Vec2::new(1920.0, 1080.0)
        }

        fn fill(&mut self, area: Rect, colour: Colour) {
            self.fills.push((area, colour));
        }

        fn text(&mut self, _position: Vec2, _text: &str, _style: TextStyle) {}

        fn measure(&self, text: &str, scale: f32) -> f32 {
            text.len() as f32 * scale
        }

        fn line_height(&self, scale: f32) -> f32 {
            scale
        }
    }

    #[test]
    fn outline_draws_four_edges_inside_the_rectangle() {
        let mut recorder = Recorder::default();
        let area = Rect::new(10.0, 20.0, 110.0, 60.0);

        recorder.outline(area, Colour::WHITE, 2.0);

        assert_eq!(recorder.fills.len(), 4);
        for (edge, _) in &recorder.fills {
            assert!(edge.left >= area.left && edge.right <= area.right);
            assert!(edge.top >= area.top && edge.bottom <= area.bottom);
        }
    }

    #[test]
    fn alignment_shifts_by_the_expected_amount() {
        assert_eq!(Alignment::Left.offset(100.0), 0.0);
        assert_eq!(Alignment::Centre.offset(100.0), -50.0);
        assert_eq!(Alignment::Right.offset(100.0), -100.0);
    }

    #[test]
    fn the_null_renderer_still_measures_sensibly() {
        let renderer = NullRenderer::new(Vec2::new(800.0, 600.0));

        assert_eq!(renderer.viewport(), Vec2::new(800.0, 600.0));
        assert!(renderer.measure("hello", 1.0) > 0.0);
        assert!(renderer.line_height(2.0) > renderer.line_height(1.0));
    }

    #[test]
    fn text_style_builders_compose() {
        let style = TextStyle::coloured(Colour::BLACK)
            .with_scale(2.0)
            .aligned(Alignment::Right)
            .without_shadow();

        assert_eq!(style.colour, Colour::BLACK);
        assert_eq!(style.scale, 2.0);
        assert_eq!(style.alignment, Alignment::Right);
        assert!(!style.shadow);
        assert_eq!(style.weight, Weight::Regular);
        assert_eq!(style.bold().weight, Weight::Bold);
    }

    #[test]
    fn a_gradient_falls_back_to_the_colour_halfway_between() {
        let mut recorder = Recorder::default();
        let area = Rect::new(0.0, 0.0, 10.0, 10.0);

        recorder.fill_rounded_gradient(area, 2.0, Colour::BLACK, Colour::WHITE);

        assert_eq!(recorder.fills.len(), 1);
        assert_eq!(recorder.fills[0].1.red, 0.5);
    }
}
