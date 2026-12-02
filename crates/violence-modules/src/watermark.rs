//! The client's name in the corner of the screen.
//!
//! The simplest possible complete module, and the reference for what one looks
//! like: identity, settings, one subscription, one handler. It needs no game
//! symbols at all, so it works on every build the client loads on — which also
//! makes it the thing to look for when checking the client is alive.
//!
//! It is drawn as the menu's own masthead is drawn — the same shaded plate,
//! the same live-shaded mark, the same name in the same weight — because a
//! client whose two visible things look like they came from different programs
//! has no look at all. Nothing here chooses a colour; the theme does.

use violence_core::input::Key;
use violence_core::math::{Rect, Vec2};
use violence_core::setting::{kind, Handle, SettingGroup};
use violence_framework::{
    ClientContext, Handles, Module, ModuleInfo, RenderEvent, Subscriptions,
};
use violence_ui::{Surface, Tone, VIOLENCE};

const INFO: ModuleInfo = ModuleInfo::new(
    "watermark",
    "Watermark",
    "Shows the client name on screen.",
    violence_framework::Category::Interface,
)
.bound_to(Key::NONE)
.enabled_by_default();

const CORNERS: &[&str] = &["Top left", "Top right", "Bottom left", "Bottom right"];

/// The build this is, shown beside the name.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Horizontal breathing room inside the plate, before scaling.
const PAD_X: f32 = 9.0;

/// Vertical breathing room inside the plate, before scaling.
const PAD_Y: f32 = 5.0;

/// The live-shaded square that stands in for a logo, before scaling.
const MARK: f32 = 11.0;

/// Gap between the mark and the name, and between the name and the version.
const GAP: f32 = 7.0;

/// How much smaller the version is than the name.
const VERSION_SCALE: f32 = 0.78;

/// How round the plate's corners are, before scaling.
const RADIUS: f32 = 7.0;

#[derive(Debug)]
pub struct Watermark {
    settings: SettingGroup,
    text: Handle<kind::Text>,
    corner: Handle<kind::Choice>,
    scale: Handle<kind::Decimal>,
    margin: Handle<kind::Integer>,
    version: Handle<kind::Toggle>,
}

impl Default for Watermark {
    fn default() -> Self {
        Self::new()
    }
}

impl Watermark {
    pub fn new() -> Self {
        let mut settings = SettingGroup::new();

        let text = settings.add_text("text", "Text", "What the watermark says.", "Violence");
        let corner =
            settings.add_choice("corner", "Corner", "Where it sits on screen.", CORNERS, 0);
        let scale = settings.add_decimal("scale", "Scale", "Text size.", 0.6, 0.5..=1.4, 0.05);
        let margin = settings.add_integer(
            "margin",
            "Margin",
            "Distance from the screen edge, in interface units.",
            5,
            0..=64,
        );
        let version =
            settings.add_toggle("version", "Version", "Show the build beside the name.", true);

        Self { settings, text, corner, scale, margin, version }
    }

    /// Where the plate goes, given how big it turned out to be.
    ///
    /// Corner-anchored rather than edge-anchored, so the plate grows inwards
    /// from whichever corner it is in and never leaves the screen when the
    /// name gets longer.
    fn place(&self, viewport: Vec2, size: Vec2) -> Vec2 {
        let margin = self.settings.get(self.margin) as f32;
        let right = viewport.x - margin - size.x;
        let bottom = viewport.y - margin - size.y;

        match self.settings.get(self.corner) {
            0 => Vec2::new(margin, margin),
            1 => Vec2::new(right, margin),
            2 => Vec2::new(margin, bottom),
            _ => Vec2::new(right, bottom),
        }
    }
}

impl Module for Watermark {
    fn info(&self) -> &ModuleInfo {
        &INFO
    }

    fn settings(&self) -> &SettingGroup {
        &self.settings
    }

    fn settings_mut(&mut self) -> &mut SettingGroup {
        &mut self.settings
    }

    fn status(&self) -> Option<String> {
        Some(self.settings.choice_name(self.corner).to_owned())
    }

    fn subscribe(subscriptions: &mut Subscriptions<'_, Self>) {
        subscriptions.on::<RenderEvent>();
    }
}

impl Handles<RenderEvent> for Watermark {
    fn handle(&mut self, _event: &mut RenderEvent, cx: &mut ClientContext<'_>) {
        let name = self.settings.get(self.text);
        if name.is_empty() {
            return;
        }

        let scale = self.settings.get(self.scale);
        let with_version = self.settings.get(self.version);

        let mut surface = Surface::new(cx.renderer(), VIOLENCE);
        // The plate is its own ground, so a shadow under the text would be a
        // shadow cast onto something an inch away.
        surface.without_shadows();

        let pad_x = PAD_X * scale;
        let pad_y = PAD_Y * scale;
        let gap = GAP * scale;
        let mark = MARK * scale;
        let version_scale = scale * VERSION_SCALE;

        let name_width = surface.measure(&name, scale);
        let version_width = if with_version { surface.measure(VERSION, version_scale) } else { 0.0 };
        let version_gap = if with_version { gap } else { 0.0 };

        let size = Vec2::new(
            pad_x + mark + gap + name_width + version_gap + version_width + pad_x,
            surface.line_height(scale) + pad_y * 2.0,
        );
        let plate = Rect::from_size(self.place(surface.viewport(), size), size);
        let middle = plate.centre().y;

        surface.glass(plate, RADIUS * scale);

        let mark_area = Rect::new(
            plate.left + pad_x,
            middle - mark * 0.5,
            plate.left + pad_x + mark,
            middle + mark * 0.5,
        );
        surface.live_rounded(mark_area, 3.5 * scale, 1.0);

        surface.label_bold(
            Vec2::new(mark_area.right + gap, middle - surface.line_height(scale) * 0.5),
            &name,
            Tone::Strong,
            scale,
        );

        if with_version {
            surface.label_right(
                plate.right - pad_x,
                middle - surface.line_height(version_scale) * 0.5,
                VERSION,
                Tone::Faint,
                version_scale,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_corner_keeps_the_plate_on_screen() {
        let mut watermark = Watermark::new();
        let viewport = Vec2::new(640.0, 333.0);
        let size = Vec2::new(90.0, 16.0);

        for corner in 0..CORNERS.len() {
            watermark.settings.set(watermark.corner, corner);
            let origin = watermark.place(viewport, size);

            assert!(origin.x >= 0.0 && origin.x + size.x <= viewport.x, "{origin}");
            assert!(origin.y >= 0.0 && origin.y + size.y <= viewport.y, "{origin}");
        }
    }

    #[test]
    fn the_corners_are_actually_different_corners() {
        let mut watermark = Watermark::new();
        let viewport = Vec2::new(640.0, 333.0);
        let size = Vec2::new(90.0, 16.0);

        let placed: Vec<Vec2> = (0..CORNERS.len())
            .map(|corner| {
                watermark.settings.set(watermark.corner, corner);
                watermark.place(viewport, size)
            })
            .collect();

        assert!(placed[0].x < placed[1].x, "top left is left of top right");
        assert!(placed[0].y < placed[2].y, "top left is above bottom left");
        assert_eq!(placed[1].x.to_bits(), placed[3].x.to_bits());
    }

    #[test]
    fn a_bigger_margin_moves_it_further_in_from_every_edge() {
        let mut watermark = Watermark::new();
        let viewport = Vec2::new(640.0, 333.0);
        let size = Vec2::new(90.0, 16.0);

        watermark.settings.set(watermark.corner, 3);
        watermark.settings.set(watermark.margin, 4);
        let near = watermark.place(viewport, size);

        watermark.settings.set(watermark.margin, 24);
        let far = watermark.place(viewport, size);

        assert!(far.x < near.x && far.y < near.y);
    }

    #[test]
    fn it_is_on_before_anyone_configures_it() {
        // The one module whose whole job is to say the client is running, so
        // it has to be running itself without being asked.
        const { assert!(INFO.starts_enabled) };
    }
}
