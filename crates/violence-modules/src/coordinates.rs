//! The player's position on screen.
//!
//! The reference for a module that needs the game rather than just the screen.
//! It declares the field offsets it reads, so on a build where those did not
//! resolve the registry refuses to enable it and says why — rather than the
//! module reading offset zero of a `LocalPlayer` and taking the game down.
//!
//! Set as a row of labelled figures rather than as a sentence: the axis
//! letters carry the accent and the figures carry the weight, so the number
//! being looked for is found without reading the line.

use violence_core::colour::Colour;
use violence_core::input::Key;
use violence_core::math::{Rect, Vec2, Vec3};
use violence_core::setting::{kind, Handle, SettingGroup};
use violence_framework::{
    Category, ClientContext, Handles, Module, ModuleInfo, RenderEvent, Subscriptions,
};
use violence_symbols::catalogue::field;
use violence_symbols::SymbolId;
use violence_ui::{Surface, VIOLENCE};

const INFO: ModuleInfo = ModuleInfo::new(
    "coordinates",
    "Coordinates",
    "Shows the player's position.",
    Category::Interface,
)
.bound_to(Key::NONE);

/// A position comes from one of two places, and which one depends on the
/// build: the actor itself up to 1.21, a component after it. Either will do.
const POSITION: &[&[SymbolId]] = &[&[field::ACTOR_POSITION.id()], violence_sdk::ecs::ROUTE];

const PLACES: &[&str] = &["Top left", "Top centre", "Bottom left"];

/// Breathing room inside the plate, before scaling.
const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 6.0;

/// The gap between one axis and the next.
const COLUMN_GAP: f32 = 11.0;

/// The gap between an axis letter and its figure.
const LABEL_GAP: f32 = 5.0;

/// How round the plate's corners are, before scaling.
const RADIUS: f32 = 7.0;

/// How much smaller an axis letter is than the figure beside it.
const LABEL_SCALE: f32 = 0.78;

/// One axis: what to call it and what it reads.
///
/// Built before anything is drawn so the plate can be sized to what it will
/// contain — a plate measured after the fact is a plate drawn over its own
/// text.
#[derive(Debug)]
struct Column {
    label: &'static str,
    figure: String,
}

impl Column {
    fn new(label: &'static str, value: f32) -> Self {
        Self { label, figure: format!("{value:.1}") }
    }
}

/// One line of the display.
#[derive(Debug)]
struct Line {
    columns: Vec<Column>,
}

impl Line {
    /// The three axes of a position.
    fn of(position: Vec3) -> Self {
        Self {
            columns: vec![
                Column::new("X", position.x),
                Column::new("Y", position.y),
                Column::new("Z", position.z),
            ],
        }
    }

    /// The same position as it would be in the nether.
    fn nether(position: Vec3) -> Self {
        let mut line = Self::of(Vec3::new(position.x / 8.0, position.y, position.z / 8.0));
        line.columns[0].label = "NX";
        line.columns[1].label = "NY";
        line.columns[2].label = "NZ";
        line
    }

    /// How wide the line will be once drawn.
    fn width(&self, surface: &Surface<'_>, scale: f32) -> f32 {
        let label_scale = scale * LABEL_SCALE;
        let mut width = 0.0;

        for (index, column) in self.columns.iter().enumerate() {
            if index > 0 {
                width += COLUMN_GAP * scale;
            }
            width += surface.measure(column.label, label_scale)
                + LABEL_GAP * scale
                + surface.measure(&column.figure, scale);
        }

        width
    }

    /// Draws the line with its top-left corner at `at`.
    fn draw(&self, surface: &mut Surface<'_>, at: Vec2, scale: f32, dim: bool, colour: Colour) {
        let label_scale = scale * LABEL_SCALE;
        let palette = surface.theme().palette;

        // The letters take the accent and the figures the reading weight, so
        // one glance finds the axis and the next reads the number. Dimmed
        // together for a secondary line, which keeps the relationship.
        let (letter, figure) = if dim {
            (colour.lerp(palette.accent, 0.18).with_alpha(0.55), colour.with_alpha(0.55))
        } else {
            (colour.lerp(palette.accent, 0.18), colour)
        };

        // Both baselines are worked out from the taller of the two, so the
        // letter sits on the figure's line rather than on its own.
        let tall = surface.line_height(scale);
        let short = surface.line_height(label_scale);

        let mut x = at.x;
        for (index, column) in self.columns.iter().enumerate() {
            if index > 0 {
                x += COLUMN_GAP * scale;
            }
            x += surface.label_in(
                Vec2::new(x, at.y + (tall - short) * 0.62),
                column.label,
                letter,
                label_scale,
            );
            x += LABEL_GAP * scale;
            x += surface.label_bold_in(Vec2::new(x, at.y), &column.figure, figure, scale);
        }
    }
}

#[derive(Debug)]
pub struct Coordinates {
    settings: SettingGroup,
    position: Handle<kind::Choice>,
    colour: Handle<kind::Colour>,
    scale: Handle<kind::Decimal>,
    show_dimension_hint: Handle<kind::Toggle>,
}

impl Default for Coordinates {
    fn default() -> Self {
        Self::new()
    }
}

impl Coordinates {
    pub fn new() -> Self {
        let mut settings = SettingGroup::new();

        let position =
            settings.add_choice("position", "Position", "Where to draw it.", PLACES, 0);
        let colour = settings.add_colour("colour", "Colour", "Text colour.", Colour::WHITE);
        let scale = settings.add_decimal("scale", "Scale", "Text size.", 0.6, 0.5..=1.4, 0.05);
        let show_dimension_hint = settings.add_toggle(
            "nether",
            "Nether coordinates",
            "Also show the position divided by eight.",
            false,
        );

        Self { settings, position, colour, scale, show_dimension_hint }
    }

    /// Where the plate's top-left corner goes, given how big it is.
    fn origin(&self, viewport: Vec2, size: Vec2) -> Vec2 {
        let margin = 8.0;

        match self.settings.get(self.position) {
            0 => Vec2::new(margin, margin),
            1 => Vec2::new((viewport.x - size.x) * 0.5, margin),
            _ => Vec2::new(margin, viewport.y - margin - size.y),
        }
    }
}

impl Module for Coordinates {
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
        Some(self.settings.choice_name(self.position).to_owned())
    }

    fn required_symbols(&self) -> &'static [SymbolId] {
        // Nothing unconditionally. Reaching the player is not a symbol on
        // modern builds — a hook publishes the pointer it is already holding —
        // so naming `ClientInstance::localPlayer` here would switch the module
        // off on every build that reaches the player the other way. What it
        // genuinely needs is somewhere to read a position from, and that is
        // what the routes below say.
        &[]
    }

    fn alternative_symbols(&self) -> &'static [&'static [SymbolId]] {
        POSITION
    }

    fn subscribe(subscriptions: &mut Subscriptions<'_, Self>) {
        subscriptions.on::<RenderEvent>();
    }
}

impl Handles<RenderEvent> for Coordinates {
    fn handle(&mut self, _event: &mut RenderEvent, cx: &mut ClientContext<'_>) {
        // No world, nothing to say. Not an error — the menu is a valid place
        // to be.
        let Some(position) = cx.game().local_player().and_then(violence_sdk::Actor::position) else {
            return;
        };

        let mut lines = vec![Line::of(position)];
        if self.settings.get(self.show_dimension_hint) {
            lines.push(Line::nether(position));
        }

        let scale = self.settings.get(self.scale);
        let colour = self.settings.get(self.colour);

        let mut surface = Surface::new(cx.renderer(), VIOLENCE);
        surface.without_shadows();

        let line_height = surface.line_height(scale);
        let leading = line_height + 3.0 * scale;
        let widest = lines.iter().map(|line| line.width(&surface, scale)).fold(0.0, f32::max);

        let size = Vec2::new(
            widest + PAD_X * scale * 2.0,
            leading * lines.len() as f32 - 3.0 * scale + PAD_Y * scale * 2.0,
        );
        let plate = Rect::from_size(self.origin(surface.viewport(), size), size);

        surface.glass(plate, RADIUS * scale);

        for (index, line) in lines.iter().enumerate() {
            let at = Vec2::new(
                plate.left + PAD_X * scale,
                plate.top + PAD_Y * scale + leading * index as f32,
            );
            line.draw(&mut surface, at, scale, index > 0, colour);
        }
    }
}

#[cfg(test)]
mod tests {
    use violence_core::version::Version;
    use violence_framework::Availability;
    use violence_symbols::SymbolTable;

    use super::*;

    #[test]
    fn it_declares_both_ways_of_getting_a_position() {
        assert_eq!(POSITION.len(), 2);
        assert!(POSITION.iter().any(|route| route.contains(&field::ACTOR_POSITION.id())));
        assert!(POSITION.iter().any(|route| route.contains(&field::ACTOR_ENTITY_CONTEXT.id())));
    }

    #[test]
    fn with_neither_route_resolved_it_is_not_available() {
        // Both ways of reading a position are missing from an empty table, so
        // there is nothing to show and the module stays switched off — with
        // both shortfalls named, because which route came closest is what
        // someone fixing a profile needs to see.
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));

        let availability = Availability::evaluate(&Coordinates::new(), &symbols);
        assert!(!availability.is_available());

        let reason = availability.to_string();
        assert!(reason.contains("Actor::position"), "{reason}");
        assert!(reason.contains("Actor::entityContext"), "{reason}");
    }

    #[test]
    fn every_position_keeps_the_plate_on_screen() {
        let mut module = Coordinates::new();
        let viewport = Vec2::new(1280.0, 720.0);
        let size = Vec2::new(220.0, 34.0);

        for place in 0..PLACES.len() {
            module.settings.set(module.position, place);
            let origin = module.origin(viewport, size);

            assert!(origin.x >= 0.0 && origin.x + size.x <= viewport.x, "{origin}");
            assert!(origin.y >= 0.0 && origin.y + size.y <= viewport.y, "{origin}");
        }
    }

    #[test]
    fn the_centre_position_is_actually_centred() {
        let mut module = Coordinates::new();
        let viewport = Vec2::new(1280.0, 720.0);
        let size = Vec2::new(220.0, 34.0);

        module.settings.set(module.position, 1);
        let origin = module.origin(viewport, size);

        assert!((origin.x + size.x * 0.5 - viewport.x * 0.5).abs() < 0.001, "{origin}");
    }

    #[test]
    fn a_line_names_every_axis_it_reads() {
        let line = Line::of(Vec3::new(1.25, -3.0, 40.0));

        let labels: Vec<&str> = line.columns.iter().map(|column| column.label).collect();
        assert_eq!(labels, ["X", "Y", "Z"]);

        let figures: Vec<&str> =
            line.columns.iter().map(|column| column.figure.as_str()).collect();
        assert_eq!(figures, ["1.2", "-3.0", "40.0"]);
    }

    #[test]
    fn the_nether_line_divides_the_horizontal_axes_only() {
        let nether = Line::nether(Vec3::new(80.0, 64.0, -16.0));

        assert_eq!(nether.columns[0].figure, "10.0");
        assert_eq!(nether.columns[1].figure, "64.0", "height is the same in both worlds");
        assert_eq!(nether.columns[2].figure, "-2.0");
    }
}
