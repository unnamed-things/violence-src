//! The vocabulary the interface is drawn in.
//!
//! The game gives the client two operations — fill a rectangle, draw a string
//! — and that is all it will ever give. A `Surface` is the layer that turns
//! those two into things worth naming: a panel, a rule, a lit edge, a run of
//! leader dots. Modules speak only in those, so no module contains a colour,
//! a hairline width, or a decision about what a selected row looks like.
//!
//! The whole look rests on one idea, which the constraint chose rather than
//! taste: with no gradients and no textures available, a surface is told apart
//! from the surface behind it by a single lit edge on its binding side.
//! Corners can be rounded when the backend can, and plain when it cannot.
//! Everything else is alignment.

use core::fmt;

use violence_core::colour::Colour;
use violence_core::math::{Rect, Vec2};
use violence_sdk::render::{Renderer, TextStyle, Weight};

use crate::theme::{Theme, Tone};

/// Spacing between leader dots, in interface units.
const LEADER_STEP: f32 = 4.0;

/// A themed view over the frame's renderer.
///
/// Borrowed for the length of one draw and no longer, because the renderer
/// behind it is only valid inside the game's own render call.
pub struct Surface<'a> {
    renderer: &'a mut dyn Renderer,
    theme: Theme,
    /// The whole view's opacity, for a menu that fades in.
    ///
    /// Multiplied into every colour that leaves the surface. One on its own,
    /// and only ever lowered by a caller that wants a fade — which is how a
    /// menu opens without each element choosing its own animation.
    fade: f32,
    /// Whether text carries the game's one-unit drop shadow.
    ///
    /// On by default because most of what the client draws sits over the
    /// world, where a shadow is the difference between legible and not. A menu
    /// turns it off: it brings its own ground, and a shadow under every label
    /// on an opaque panel reads as a printing fault.
    shadowed: bool,
}

impl fmt::Debug for Surface<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Surface").field("viewport", &self.renderer.viewport()).finish()
    }
}

impl<'a> Surface<'a> {
    pub fn new(renderer: &'a mut dyn Renderer, theme: Theme) -> Self {
        Self { renderer, theme, fade: 1.0, shadowed: true }
    }

    /// Drops the drop shadow from every piece of text drawn from here.
    pub fn without_shadows(&mut self) -> &mut Self {
        self.shadowed = false;
        self
    }

    /// Sets how opaque everything drawn from here is, in one go.
    pub fn with_fade(&mut self, fade: f32) -> &mut Self {
        self.fade = fade.clamp(0.0, 1.0);
        self
    }

    /// Applies the surface's fade to a colour.
    fn veil(&self, colour: Colour) -> Colour {
        colour.with_alpha(colour.alpha * self.fade)
    }

    pub const fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn viewport(&self) -> Vec2 {
        self.renderer.viewport()
    }

    /// The width `text` would occupy.
    pub fn measure(&self, text: &str, scale: f32) -> f32 {
        self.renderer.measure(text, scale)
    }

    /// The height of one line of text.
    pub fn line_height(&self, scale: f32) -> f32 {
        self.renderer.line_height(scale)
    }

    /// Pushes the world back, so what is drawn in front of it reads as being
    /// in front of it.
    ///
    /// Does nothing on a backend that composites a frame more than once, where
    /// the same veil would be laid down two or three times and come out black.
    /// Silently, and correctly: the caller wanted the panel set apart, the
    /// panel is set apart by its mat either way, and a menu that blacks out
    /// the screen on a fallback renderer would be worse than one that does not
    /// dim at all.
    pub fn scrim(&mut self) {
        if !self.renderer.composites_once() {
            return;
        }

        let viewport = self.viewport();
        let colour = self.veil(self.theme.palette.void.with_alpha(self.theme.metrics.scrim));

        self.renderer.fill(Rect::new(0.0, 0.0, viewport.x, viewport.y), colour);
    }

    /// An opaque border around a panel, to lift it off whatever is behind it.
    ///
    /// Opaque, and that is the whole design of it. The obvious way to set a
    /// panel apart is to dim the screen behind it, and the client cannot: the
    /// game renders each screen layer in its own call, so anything translucent
    /// the client draws is drawn two or three times a frame and compounds into
    /// black. A colour that is already solid looks the same however many times
    /// it lands.
    pub fn mat(&mut self, area: Rect, spread: f32) {
        self.renderer.fill(
            Rect::new(
                area.left - spread,
                area.top - spread,
                area.right + spread,
                area.bottom + spread,
            ),
            self.veil(self.theme.palette.void),
        );
    }

    /// A raw fill in a tone, for a marker with no other name.
    pub fn block(&mut self, area: Rect, tone: Tone) {
        self.renderer.fill(area, self.veil(self.theme.colour(tone)));
    }

    /// A raw fill in an exact colour, for the rare thing a tone cannot say.
    pub fn wash(&mut self, area: Rect, colour: Colour) {
        self.renderer.fill(area, self.veil(colour));
    }

    /// A wash whose final pixel is stable when Minecraft renders several UI
    /// layers in one frame. The requested translucent colour is first mixed
    /// against the panel ground, then emitted opaque, so rapid UI animation
    /// cannot make its background pulse as layer count changes.
    pub fn stable_wash(&mut self, area: Rect, colour: Colour) {
        self.renderer.fill(area, self.stable_over_panel(colour));
    }

    /// A surface: its ground, its outline, and the lit edge that binds it.
    ///
    /// The edge is on the left because everything inside a panel is read from
    /// the left, so that is the side the eye already starts at.
    pub fn panel(&mut self, area: Rect) {
        let Theme { palette, metrics } = self.theme;

        self.renderer.fill(area, palette.panel);
        self.renderer.outline(area, palette.hairline, metrics.hairline);
        self.renderer
            .fill(Rect::new(area.left, area.top, area.left + metrics.edge, area.bottom), palette.accent);
    }

    /// The ground of a row that is being pointed at, with its own lit edge.
    pub fn selection(&mut self, area: Rect) {
        let Theme { palette, metrics } = self.theme;

        self.renderer.fill(area, self.veil(palette.raised));
        self.renderer
            .fill(Rect::new(area.left, area.top, area.left + metrics.edge, area.bottom), self.veil(palette.hot));
    }

    /// A horizontal separator across `left..right`.
    pub fn rule(&mut self, left: f32, right: f32, y: f32) {
        let thickness = self.theme.metrics.hairline;
        self.renderer
            .fill(Rect::new(left, y, right, y + thickness), self.veil(self.theme.palette.hairline));
    }

    /// A vertical separator down `top..bottom`.
    pub fn column_rule(&mut self, x: f32, top: f32, bottom: f32) {
        let thickness = self.theme.metrics.hairline;
        self.renderer
            .fill(Rect::new(x, top, x + thickness, bottom), self.veil(self.theme.palette.hairline));
    }

    /// A run of dots joining two columns of a list.
    ///
    /// Drawn as squares rather than written as full stops: the interface
    /// cannot measure the game's font exactly, and a row of glyphs whose width
    /// is a guess would drift out of the gap it is meant to fill. Geometry
    /// lands where it is put.
    pub fn leaders(&mut self, from: f32, to: f32, y: f32, tone: Tone) {
        let colour = self.veil(self.theme.colour(tone));
        let size = self.theme.metrics.hairline;

        let mut x = from;
        while x + size <= to {
            self.renderer.fill(Rect::new(x, y, x + size, y + size), colour);
            x += LEADER_STEP;
        }
    }

    /// Text with its top-left corner at `at`. Returns how wide it was.
    pub fn label(&mut self, at: Vec2, text: &str, tone: Tone, scale: f32) -> f32 {
        self.write(at, text, self.theme.colour(tone), scale, Weight::Regular)
    }

    /// The same, in the heavier of the two weights.
    pub fn label_bold(&mut self, at: Vec2, text: &str, tone: Tone, scale: f32) -> f32 {
        self.write(at, text, self.theme.colour(tone), scale, Weight::Bold)
    }

    /// Text in an exact colour, for a tone that has been faded or mixed.
    pub fn label_in(&mut self, at: Vec2, text: &str, colour: Colour, scale: f32) -> f32 {
        self.write(at, text, colour, scale, Weight::Regular)
    }

    /// The same, in the heavier weight.
    pub fn label_bold_in(&mut self, at: Vec2, text: &str, colour: Colour, scale: f32) -> f32 {
        self.write(at, text, colour, scale, Weight::Bold)
    }

    /// Text ending at `right`, for a column that reads from the other side.
    pub fn label_right(&mut self, right: f32, y: f32, text: &str, tone: Tone, scale: f32) -> f32 {
        let width = self.renderer.measure(text, scale);
        self.label(Vec2::new(right - width, y), text, tone, scale);
        width
    }

    /// Right-aligned text in an exact colour.
    pub fn label_right_in(
        &mut self,
        right: f32,
        y: f32,
        text: &str,
        colour: Colour,
        scale: f32,
    ) -> f32 {
        let width = self.renderer.measure(text, scale);
        self.write(Vec2::new(right - width, y), text, colour, scale, Weight::Regular);
        width
    }

    /// The one place text actually reaches the renderer.
    fn write(&mut self, at: Vec2, text: &str, colour: Colour, scale: f32, weight: Weight) -> f32 {
        let mut style = TextStyle::coloured(self.veil(colour)).with_scale(scale);
        style.weight = weight;
        if !self.shadowed {
            style = style.without_shadow();
        }
        self.renderer.text(at, text, style);
        self.renderer.measure(text, scale)
    }

    /// A sidebar category item that is currently active.
    ///
    /// Like [`selection`] but uses the accent colour for the edge rather than
    /// the hot colour — the sidebar marks *which section you are in*, not
    /// *what the cursor is touching right now*.
    pub fn sidebar_item(&mut self, area: Rect) {
        let Theme { palette, metrics } = self.theme;
        self.renderer.fill(area, self.veil(palette.raised));
        self.renderer.fill(
            Rect::new(area.left, area.top, area.left + metrics.edge, area.bottom),
            self.veil(palette.accent),
        );
    }

    /// The background of an expanded module's settings area.
    ///
    /// Slightly darker than the panel (uses void) so the settings region reads
    /// as inset below the module header, and a hairline rule on its top edge
    /// to mark the boundary.
    pub fn expand_bg(&mut self, area: Rect) {
        self.renderer.fill(area, self.veil(self.theme.palette.void));
        let h = self.theme.metrics.hairline;
        self.renderer.fill(
            Rect::new(area.left, area.top, area.right, area.top + h),
            self.veil(self.theme.palette.hairline),
        );
    }

    /// A soft halo behind a panel, so it floats rather than sits.
    ///
    /// Built from four translucent rings of the panel colour, each a little
    /// larger and a little fainter than the last. A backend with real
    /// gradients could do this in one call, but a stack of rounded rectangles
    /// needs nothing but what the trait already offers, and the fallback from
    /// four translucent fills to nothing is seamless.
    pub fn glow(&mut self, area: Rect, colour: Colour, spread: f32) {
        if !self.renderer.composites_once() {
            return;
        }

        // Four rings: each is one step larger and one step fainter, so the
        // glow reads as continuous instead of banded. The colour's own alpha
        // multiplies every ring, which is how a caller fades the whole glow
        // in or out with one number. Fully transparent rings would be a
        // wasted draw, so the last one stops just above nothing.
        for ring in 0..4 {
            let reach = spread * (ring as f32 + 1.0) / 4.0;
            let step = 0.13 / (ring as f32 + 1.0);
            if colour.alpha * step <= 0.01 {
                break;
            }
            self.renderer.fill_rounded(
                area.expanded(reach),
                spread * 0.7,
                self.veil(colour.with_alpha(colour.alpha * step)),
            );
        }
    }

    /// A panel whose corners are rounded.
    ///
    /// Same surface as [`panel`] — ground, outline, lit edge — with the only
    /// difference being the shape of the ground. Rounded rectangles do not
    /// compose with anything, so this is a rounded look only when the backend
    /// can draw one and a sharp look otherwise.
    pub fn panel_rounded(&mut self, area: Rect, radius: f32) {
        let Theme { palette, metrics } = self.theme;

        self.renderer.fill_rounded(area, radius, self.veil(palette.panel));
        self.renderer.outline_rounded(area, radius, self.veil(palette.hairline), metrics.hairline);
        self.renderer.fill(
            Rect::new(area.left, area.top, area.left + metrics.edge, area.bottom),
            self.veil(palette.accent),
        );
    }

    /// A floating panel: rounded ground and a hairline outline, no lit edge.
    ///
    /// The lit edge exists to bind a surface to the one behind it. A panel
    /// that floats — lifted by a glow, meant to feel like glass rather than
    /// like a card in a stack — has no such binding, and the edge would just
    /// read as a stray stripe of colour.
    pub fn panel_soft(&mut self, area: Rect, radius: f32) {
        self.renderer.fill_rounded(area, radius, self.veil(self.theme.palette.panel));
        self.renderer.outline_rounded(
            area,
            radius,
            self.veil(self.theme.palette.hairline),
            self.theme.metrics.hairline,
        );
    }

    /// A rounded background for a single item, in a tone.
    ///
    /// The geometric sibling of [`pill`], for items whose area is a proper
    /// rectangle rather than a chip. Transparent colours draw nothing, the
    /// same rule [`wash`] lives by.
    pub fn round_rect(&mut self, area: Rect, radius: f32, tone: Tone) {
        self.renderer.fill_rounded(area, radius, self.veil(self.theme.colour(tone)));
    }

    /// A rounded "pill" of ground for a single item, like a keycap or a chip.
    pub fn pill(&mut self, area: Rect, radius: f32, tone: Tone) {
        self.renderer.fill_rounded(area, radius, self.veil(self.theme.colour(tone)));
    }

    /// A translucent wash over an area, so content behind it stays legible.
    ///
    /// Like [`scrim`], gated on the backend drawing once: a wash laid down
    /// twice a frame is a wash twice as dark.
    pub fn tint(&mut self, area: Rect, colour: Colour) {
        if colour.is_visible() && self.renderer.composites_once() {
            self.renderer.fill(area, self.veil(colour));
        }
    }

    /// Confines everything drawn until [`Surface::unclip`] to `area`.
    pub fn clip(&mut self, area: Rect) {
        self.renderer.push_clip(area);
    }

    /// Lifts the innermost clip.
    pub fn unclip(&mut self) {
        self.renderer.pop_clip();
    }

    /// A rounded fill shading from `top` to `bottom`.
    pub fn gradient_rounded(&mut self, area: Rect, radius: f32, top: Colour, bottom: Colour) {
        self.renderer
            .fill_rounded_gradient(area, radius, self.veil(top), self.veil(bottom));
    }

    /// A rounded fill in the theme's live shading, at `strength`.
    ///
    /// The one call anything that is *on* should make, so that every live
    /// thing in the client shades the same way and fades the same way.
    pub fn live_rounded(&mut self, area: Rect, radius: f32, strength: f32) {
        if strength <= 0.0 {
            return;
        }
        let (from, to) = self.theme.palette.live();
        let strength = strength.clamp(0.0, 1.0);
        self.gradient_rounded(
            area,
            radius,
            from.with_alpha(from.alpha * strength),
            to.with_alpha(to.alpha * strength),
        );
    }

    /// The menu's own ground: a shaded panel with a hairline all round it.
    ///
    /// Shaded rather than flat because a single flat rectangle the size of a
    /// window is the one thing that always looks unfinished — the eye reads
    /// the faint vertical fall as depth and stops asking. The shading is the
    /// panel colour lightened at the top and deepened at the bottom, so it is
    /// still one colour rather than two.
    pub fn glass(&mut self, area: Rect, radius: f32) {
        // Bedrock can invoke the UI renderer once for each screen layer.
        // A translucent panel compounds differently as those layers appear
        // and disappear, making the world behind the menu visibly pulse.
        // Solid glass is stable across repeated compositing.
        let ground = if self.renderer.composites_once() {
            self.theme.palette.panel
        } else {
            self.theme.palette.panel.with_alpha(1.0)
        };
        let lift = Colour::new(
            (ground.red + 0.045).min(1.0),
            (ground.green + 0.035).min(1.0),
            (ground.blue + 0.06).min(1.0),
            ground.alpha,
        );
        let sink = Colour::new(
            (ground.red - 0.012).max(0.0),
            (ground.green - 0.010).max(0.0),
            (ground.blue - 0.016).max(0.0),
            ground.alpha,
        );

        self.gradient_rounded(area, radius, lift, sink);
        self.outline_rounded(area, radius, self.theme.palette.hairline);
    }

    /// A toggle switch, at `amount` of the way from off to on.
    ///
    /// Continuous rather than binary, because the whole difference between a
    /// switch that feels made and one that feels drawn is that the knob
    /// travels. At zero it is a dim capsule with a grey knob; at one it is the
    /// live shading with a white one; in between it is both, crossfaded, with
    /// the knob wherever the animation has got to.
    pub fn switch(&mut self, area: Rect, amount: f32) {
        let amount = amount.clamp(0.0, 1.0);
        let radius = area.height() * 0.5;
        let inset = area.height() * 0.16;
        let knob = area.height() - inset * 2.0;
        let travel = area.width() - knob - inset * 2.0;
        let knob_x = area.left + inset + travel * amount;

        self.renderer
            .fill_rounded(area, radius, self.veil(Colour::WHITE.with_alpha(0.07)));
        self.live_rounded(area, radius, amount);

        let knob_colour = Colour::from_rgb(0x8C_82A0).lerp(Colour::WHITE, amount);
        self.renderer.fill_rounded(
            Rect::new(knob_x, area.top + inset, knob_x + knob, area.bottom - inset),
            knob * 0.5,
            self.veil(knob_colour),
        );
    }

    /// The small round dot of a setting toggle, as the mock-up draws them.
    ///
    /// A circle when on — accent, with a lit ring — and a hollow ring when
    /// off. The ring is drawn as a filled circle in the ground colour over a
    /// filled circle in the border colour, which is two fills rather than a
    /// stroke: the interface has no strokes, only ground.
    pub fn dot(&mut self, centre: Vec2, radius: f32, on: bool) {
        let area = Rect::new(
            centre.x - radius,
            centre.y - radius,
            centre.x + radius,
            centre.y + radius,
        );

        if on {
            self.renderer
                .fill_rounded(area, radius, self.veil(self.theme.palette.accent));
        } else {
            self.renderer
                .fill_rounded(area, radius, self.veil(Colour::WHITE.with_alpha(0.10)));
            self.renderer.fill_rounded(
                area.expanded(-1.0),
                (radius - 1.0).max(0.0),
                self.veil(self.theme.palette.panel),
            );
        }
    }

    /// A slider track with its filled range and a thumb, for one bounded
    /// value.
    ///
    /// `fraction` is clamped here, so a caller can hand over a raw ratio
    /// without a rounding worry of its own. The track is a capsule; the filled
    /// range carries the accent, and the thumb is a small lit circle sitting
    /// on the boundary between the two.
    pub fn slider(&mut self, area: Rect, fraction: f32) {
        let fraction = fraction.clamp(0.0, 1.0);
        let radius = area.height() * 0.5;

        self.renderer
            .fill_rounded(area, radius, self.veil(Colour::WHITE.with_alpha(0.07)));

        // A filled run shorter than it is tall is a smear rather than a bar,
        // so nothing is drawn until there is room for a capsule.
        let filled = Rect::new(
            area.left,
            area.top,
            area.left + (area.width() * fraction).max(0.0),
            area.bottom,
        );
        if filled.width() > area.height() * 0.5 {
            self.live_rounded(filled, radius, 1.0);
        }

        let thumb_r = area.height() * 0.85;
        let thumb = Vec2::new(
            area.left + thumb_r + (area.width() - thumb_r * 2.0) * fraction,
            area.centre().y,
        );
        self.knob(thumb, thumb_r, Colour::WHITE);
    }

    /// A rounded wash in an exact colour: the translucent sibling of
    /// [`round_rect`], for glass grounds a tone cannot say.
    pub fn wash_rounded(&mut self, area: Rect, radius: f32, colour: Colour) {
        if colour.is_visible() {
            self.renderer.fill_rounded(area, radius, self.veil(colour));
        }
    }

    /// The rounded counterpart to [`Self::stable_wash`].
    pub fn stable_wash_rounded(&mut self, area: Rect, radius: f32, colour: Colour) {
        if colour.is_visible() {
            self.renderer.fill_rounded(area, radius, self.stable_over_panel(colour));
        }
    }

    fn stable_over_panel(&self, colour: Colour) -> Colour {
        if self.renderer.composites_once() {
            return self.veil(colour);
        }

        let panel = self.theme.palette.panel.with_alpha(1.0);
        panel.lerp(colour.with_alpha(1.0), colour.alpha * self.fade).with_alpha(1.0)
    }

    /// A hairline border just inside `area`, with rounded corners.
    ///
    /// A stroke, not a pair of fills. The obvious way to fake a border without
    /// one — fill the shape in the border colour, then cover the middle back
    /// over — needs a single opaque colour to cover with, and there is not one
    /// here: the ground it sits on is shaded and lets the world through.
    pub fn outline_rounded(&mut self, area: Rect, radius: f32, colour: Colour) {
        let thickness = self.theme.metrics.hairline;
        if !colour.is_visible() || area.width() < thickness * 2.0 || area.height() < thickness * 2.0
        {
            return;
        }
        self.renderer.outline_rounded(area, radius, self.veil(colour), thickness);
    }

    /// A small solid knob, as a slider's or a switch's handle.
    ///
    /// Nothing more than a filled circle in an exact colour — the one shape
    /// the dot's hollow/lit vocabulary does not cover, because a handle is
    /// neither state nor marker but a thing the hand grips.
    pub fn knob(&mut self, centre: Vec2, radius: f32, colour: Colour) {
        if radius <= 0.0 {
            return;
        }
        self.renderer.fill_rounded(
            Rect::new(centre.x - radius, centre.y - radius, centre.x + radius, centre.y + radius),
            radius,
            self.veil(colour),
        );
    }

    /// A chevron pointing right, as an expansion marker.
    ///
    /// Built from two diagonal runs of small squares — the interface has no
    /// lines, only ground, and a stair of dots reads as a diagonal at the
    /// sizes a chevron needs.
    pub fn chevron(&mut self, at: Vec2, size: f32, tone: Tone) {
        let step = (size / 3.0).max(1.0);
        let colour = self.veil(self.theme.colour(tone));
        let dot = step * 0.8;

        for i in 0..3 {
            let x = at.x + i as f32 * step;
            let up = at.y - i as f32 * step;
            let down = at.y + i as f32 * step;
            self.renderer.fill(Rect::new(x, up, x + dot, up + dot), colour);
            self.renderer.fill(Rect::new(x, down, x + dot, down + dot), colour);
        }
    }

    /// A chevron pointing down, as a collapse marker.
    ///
    /// The mirror of [`chevron`]: the same stair of squares, flipped, so an
    /// expanded row's marker reads as pointing at what it opened.
    pub fn chevron_down(&mut self, at: Vec2, size: f32, tone: Tone) {
        let step = (size / 3.0).max(1.0);
        let colour = self.veil(self.theme.colour(tone));
        let dot = step * 0.8;

        for i in 0..3 {
            let x = at.x - i as f32 * step;
            let up = at.y - i as f32 * step;
            let down = at.y + i as f32 * step;
            self.renderer.fill(Rect::new(x, up, x + dot, up + dot), colour);
            self.renderer.fill(Rect::new(x, down, x + dot, down + dot), colour);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::VIOLENCE;

    /// Records what it was asked to draw, so layout can be checked without a
    /// game attached.
    #[derive(Default)]
    struct Recorder {
        fills: Vec<(Rect, Colour)>,
        texts: Vec<(Vec2, String)>,
    }

    impl Renderer for Recorder {
        fn viewport(&self) -> Vec2 {
            Vec2::new(640.0, 360.0)
        }

        fn fill(&mut self, area: Rect, colour: Colour) {
            self.fills.push((area, colour));
        }

        fn text(&mut self, position: Vec2, text: &str, _style: TextStyle) {
            self.texts.push((position, text.to_owned()));
        }

        fn measure(&self, text: &str, scale: f32) -> f32 {
            text.chars().count() as f32 * 6.0 * scale
        }

        fn line_height(&self, scale: f32) -> f32 {
            10.0 * scale
        }
    }

    #[test]
    fn a_panel_is_a_ground_an_outline_and_one_lit_edge() {
        let mut recorder = Recorder::default();
        let area = Rect::new(10.0, 20.0, 210.0, 120.0);

        Surface::new(&mut recorder, VIOLENCE).panel(area);

        // Ground, four outline edges, and the lit edge.
        assert_eq!(recorder.fills.len(), 6);
        assert_eq!(recorder.fills[0].0, area);

        let (lit, colour) = *recorder.fills.last().unwrap();
        assert_eq!(colour, VIOLENCE.palette.accent);
        assert_eq!(lit.left.to_bits(), area.left.to_bits());
        assert_eq!(lit.width().to_bits(), VIOLENCE.metrics.edge.to_bits());
    }

    /// A backend that lands everything two or three times a frame, which is
    /// what the game's own interface renderer does.
    #[derive(Default)]
    struct Repeating(Recorder);

    impl Renderer for Repeating {
        fn viewport(&self) -> Vec2 {
            self.0.viewport()
        }

        fn fill(&mut self, area: Rect, colour: Colour) {
            self.0.fill(area, colour);
        }

        fn text(&mut self, position: Vec2, text: &str, style: TextStyle) {
            self.0.text(position, text, style);
        }

        fn measure(&self, text: &str, scale: f32) -> f32 {
            self.0.measure(text, scale)
        }

        fn line_height(&self, scale: f32) -> f32 {
            self.0.line_height(scale)
        }

        fn composites_once(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_scrim_veils_the_world_without_hiding_it() {
        let mut recorder = Recorder::default();
        Surface::new(&mut recorder, VIOLENCE).scrim();

        let (area, colour) = recorder.fills[0];
        assert_eq!(area, Rect::new(0.0, 0.0, 640.0, 360.0));
        assert!(colour.alpha < 1.0, "a scrim that hides the world is a wall");
        assert!(colour.alpha > 0.4, "and one that hides nothing is not a scrim");
    }

    #[test]
    fn a_backend_that_repeats_a_frame_gets_no_scrim_at_all() {
        // Three quarters opaque, laid down three times, is black. Not dimming
        // is the better of the two wrong answers, and it is the one taken.
        let mut repeating = Repeating::default();
        Surface::new(&mut repeating, VIOLENCE).scrim();

        assert!(repeating.0.fills.is_empty());
    }

    #[test]
    fn a_mat_surrounds_its_panel_and_is_opaque() {
        let mut recorder = Recorder::default();
        let area = Rect::new(100.0, 50.0, 300.0, 200.0);

        Surface::new(&mut recorder, VIOLENCE).mat(area, 6.0);

        let (mat, colour) = recorder.fills[0];
        assert!(mat.left < area.left && mat.right > area.right);
        assert!(mat.top < area.top && mat.bottom > area.bottom);

        // Opacity is the requirement, not a preference: the client draws once
        // per screen layer, so anything translucent compounds within a frame.
        assert_eq!(colour.alpha.to_bits(), 1.0_f32.to_bits());
    }

    #[test]
    fn leaders_stay_inside_the_gap_they_are_given() {
        let mut recorder = Recorder::default();
        Surface::new(&mut recorder, VIOLENCE).leaders(100.0, 140.0, 50.0, Tone::Faint);

        assert!(!recorder.fills.is_empty());
        for (dot, _) in &recorder.fills {
            assert!(dot.left >= 100.0 && dot.right <= 140.0, "{dot:?}");
        }
    }

    #[test]
    fn a_gap_too_small_for_a_dot_gets_none() {
        let mut recorder = Recorder::default();
        Surface::new(&mut recorder, VIOLENCE).leaders(100.0, 100.5, 50.0, Tone::Faint);

        assert!(recorder.fills.is_empty());
    }

    #[test]
    fn right_aligned_text_ends_where_it_was_told_to() {
        let mut recorder = Recorder::default();
        let width = Surface::new(&mut recorder, VIOLENCE)
            .label_right(300.0, 40.0, "ON", Tone::Accent, 1.0);

        let (position, text) = recorder.texts[0].clone();
        assert_eq!(text, "ON");
        assert_eq!((position.x + width).to_bits(), 300.0_f32.to_bits());
    }

    #[test]
    fn a_fade_scales_every_alpha_and_recovers_at_one() {
        // The whole menu fades by one number, so every colour that leaves the
        // surface has to carry the fade — and a fade of one must change
        // nothing at all, or drawing without fading would look wrong forever.
        let mut recorder = Recorder::default();
        Surface::new(&mut recorder, VIOLENCE).with_fade(0.5).wash(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Colour::WHITE.with_alpha(0.8),
        );
        let (_, washed) = recorder.fills[0];
        assert!((washed.alpha - 0.4).abs() < 1e-4, "{washed}");

        let mut recorder = Recorder::default();
        Surface::new(&mut recorder, VIOLENCE).with_fade(1.0).wash(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Colour::WHITE.with_alpha(0.8),
        );
        let (_, washed) = recorder.fills[0];
        assert!((washed.alpha - 0.8).abs() < 1e-4, "{washed}");
    }

    #[test]
    fn a_glow_is_a_stack_of_larger_fainter_rings() {
        let mut recorder = Recorder::default();
        let area = Rect::new(100.0, 50.0, 200.0, 100.0);

        Surface::new(&mut recorder, VIOLENCE).glow(area, VIOLENCE.palette.accent, 8.0);

        assert_eq!(recorder.fills.len(), 4);
        for (window, pair) in recorder.fills.windows(2).enumerate() {
            let (inner, _) = pair[0];
            let (outer, _) = pair[1];
            assert!(outer.left < inner.left && outer.right > inner.right, "ring {window}");
        }
    }

    #[test]
    fn a_glow_is_skipped_when_a_frame_lands_more_than_once() {
        // Translucent rings laid down twice a frame would be twice as dark, so
        // a backend that repeats its frame gets no glow at all — the same rule
        // the scrim lives by.
        let mut repeating = Repeating::default();
        Surface::new(&mut repeating, VIOLENCE).glow(
            Rect::new(100.0, 50.0, 200.0, 100.0),
            VIOLENCE.palette.accent,
            8.0,
        );

        assert!(repeating.0.fills.is_empty());
    }

    #[test]
    fn a_panel_rounded_is_a_panel_with_a_rounded_ground() {
        let mut recorder = Recorder::default();
        let area = Rect::new(10.0, 20.0, 210.0, 120.0);

        Surface::new(&mut recorder, VIOLENCE).panel_rounded(area, 8.0);

        // Ground, four outline edges, and the lit edge — exactly the six a
        // plain panel draws; only the ground is a rounded call.
        assert_eq!(recorder.fills.len(), 6);
        assert_eq!(recorder.fills[0].0, area);
    }

    #[test]
    fn a_pill_is_a_single_rounded_fill_in_a_tone() {
        let mut recorder = Recorder::default();
        let area = Rect::new(0.0, 0.0, 30.0, 14.0);

        Surface::new(&mut recorder, VIOLENCE).pill(area, 7.0, Tone::Accent);

        assert_eq!(recorder.fills.len(), 1);
        assert_eq!(recorder.fills[0].0, area);
        assert_eq!(recorder.fills[0].1, VIOLENCE.palette.accent);
    }

    #[test]
    fn a_tint_is_a_translucent_fill() {
        let mut recorder = Recorder::default();
        let area = Rect::new(5.0, 5.0, 55.0, 25.0);

        Surface::new(&mut recorder, VIOLENCE).tint(area, Colour::BLACK.with_alpha(0.4));

        let (window, colour) = recorder.fills[0];
        assert_eq!(window, area);
        assert!(colour.alpha < 1.0);
    }

    #[test]
    fn a_tint_on_a_repeating_backend_draws_nothing() {
        let mut repeating = Repeating::default();
        Surface::new(&mut repeating, VIOLENCE)
            .tint(Rect::new(5.0, 5.0, 55.0, 25.0), Colour::BLACK.with_alpha(0.4));

        assert!(repeating.0.fills.is_empty());
    }

    #[test]
    fn a_switch_knob_travels_with_the_amount() {
        let area = Rect::new(0.0, 0.0, 34.0, 18.0);

        // The knob is the last thing a switch draws, whatever else it laid
        // down first, so its position is the last fill's.
        let knob_at = |amount: f32| {
            let mut recorder = Recorder::default();
            Surface::new(&mut recorder, VIOLENCE).switch(area, amount);
            recorder.fills.last().copied().expect("a switch draws a knob")
        };

        let (off, _) = knob_at(0.0);
        let (half, _) = knob_at(0.5);
        let (on, _) = knob_at(1.0);

        assert!(off.left < half.left, "the knob should have left the off end");
        assert!(half.left < on.left, "the knob should still be travelling");
        assert!(on.right <= area.right, "the knob should stay inside the capsule");
    }

    #[test]
    fn a_switch_brightens_its_knob_as_it_turns_on() {
        let area = Rect::new(0.0, 0.0, 34.0, 18.0);

        let knob_colour = |amount: f32| {
            let mut recorder = Recorder::default();
            Surface::new(&mut recorder, VIOLENCE).switch(area, amount);
            recorder.fills.last().copied().expect("a switch draws a knob").1
        };

        let off = knob_colour(0.0);
        let on = knob_colour(1.0);

        assert_eq!(on, Colour::WHITE);
        assert!(off.red < on.red && off.green < on.green && off.blue < on.blue);
    }

    #[test]
    fn a_glass_panel_shades_from_light_to_dark() {
        #[derive(Default)]
        struct Shaded {
            gradients: Vec<(Colour, Colour)>,
        }

        impl Renderer for Shaded {
            fn viewport(&self) -> Vec2 {
                Vec2::new(800.0, 600.0)
            }
            fn fill(&mut self, _area: Rect, _colour: Colour) {}
            fn fill_rounded_gradient(
                &mut self,
                _area: Rect,
                _radius: f32,
                top: Colour,
                bottom: Colour,
            ) {
                self.gradients.push((top, bottom));
            }
            fn text(&mut self, _position: Vec2, _text: &str, _style: TextStyle) {}
            fn measure(&self, text: &str, scale: f32) -> f32 {
                text.len() as f32 * scale
            }
            fn line_height(&self, scale: f32) -> f32 {
                scale
            }
        }

        let mut shaded = Shaded::default();
        Surface::new(&mut shaded, VIOLENCE).glass(Rect::new(0.0, 0.0, 200.0, 100.0), 8.0);

        let (top, bottom) = shaded.gradients[0];
        assert!(top.red > bottom.red && top.blue > bottom.blue);
        // Still the panel colour: a ground that shades into a different colour
        // stops reading as one surface.
        assert!((top.alpha - VIOLENCE.palette.panel.alpha).abs() < 0.001);
    }
}
