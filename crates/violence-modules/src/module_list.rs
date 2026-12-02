//! The list of switched-on modules.
//!
//! The reference for a module that watches the client rather than the game. It
//! subscribes with [`Subscriptions::always`] so it keeps its animation state
//! current even while switched off, and it listens for
//! [`ModuleToggledEvent`](violence_framework::ModuleToggledEvent) rather than
//! polling the registry — which it could not borrow mid-dispatch anyway.
//!
//! Each entry is a chip in the menu's own material, with the live shading down
//! its outer edge. The edge is on the right because the list is right-aligned:
//! the accent belongs on the side the eye arrives at, which is the side the
//! chips are flush with.

use std::collections::BTreeMap;

use violence_core::colour::Colour;
use violence_core::input::Key;
use violence_core::math::{Rect, Vec2};
use violence_core::setting::{kind, Handle, SettingGroup};
use violence_framework::{
    Category, ClientContext, Handles, Module, ModuleInfo, ModuleToggledEvent, Priority,
    RenderEvent, Subscriptions,
};
use violence_ui::{Surface, VIOLENCE};

const INFO: ModuleInfo = ModuleInfo::new(
    "module_list",
    "Module List",
    "Lists the modules that are switched on.",
    Category::Interface,
)
.bound_to(Key::NONE);

const ORDERINGS: &[&str] = &["Alphabetical", "Longest first", "Shortest first"];

/// How quickly an entry slides in or out, as a fraction per frame.
const SLIDE_RATE: f32 = 0.25;

/// Below this the entry has finished leaving and can be dropped.
const GONE: f32 = 0.01;

/// Breathing room inside a chip, before scaling.
const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 5.0;

/// The gap between one chip and the next, and from the screen edge.
const GAP: f32 = 4.0;
const MARGIN: f32 = 12.0;

/// The live-shaded edge down the outer side of a chip.
const EDGE: f32 = 2.5;

/// How far a chip travels as it arrives, before scaling.
const SLIDE: f32 = 16.0;

/// How round a chip's corners are, before scaling.
const RADIUS: f32 = 6.0;

#[derive(Debug, Clone)]
struct Entry {
    label: &'static str,
    /// 0.0 fully hidden, 1.0 fully shown. Animated towards `target`.
    shown: f32,
    target: f32,
}

#[derive(Debug)]
pub struct ModuleList {
    settings: SettingGroup,
    ordering: Handle<kind::Choice>,
    colour: Handle<kind::Colour>,
    scale: Handle<kind::Decimal>,
    animate: Handle<kind::Toggle>,
    /// Keyed by module identifier so a toggle can find its own entry.
    entries: BTreeMap<&'static str, Entry>,
}

impl Default for ModuleList {
    fn default() -> Self {
        Self::new()
    }
}

impl ModuleList {
    pub fn new() -> Self {
        let mut settings = SettingGroup::new();

        let ordering =
            settings.add_choice("order", "Order", "How to sort the list.", ORDERINGS, 1);
        let colour = settings.add_colour(
            "colour",
            "Colour",
            "Text colour.",
            Colour::from_rgb(0xE0_E0_E0),
        );
        let scale = settings.add_decimal("scale", "Scale", "Text size.", 0.5, 0.5..=1.4, 0.05);
        let animate =
            settings.add_toggle("animate", "Animate", "Slide entries in and out.", true);

        Self { settings, ordering, colour, scale, animate, entries: BTreeMap::new() }
    }

    /// Entries to draw this frame, in the configured order.
    fn ordered(&self) -> Vec<&Entry> {
        let mut visible: Vec<&Entry> =
            self.entries.values().filter(|entry| entry.shown > GONE).collect();

        match self.settings.get(self.ordering) {
            0 => visible.sort_by(|left, right| left.label.cmp(right.label)),
            1 => visible.sort_by(|left, right| {
                right.label.len().cmp(&left.label.len()).then_with(|| left.label.cmp(right.label))
            }),
            _ => visible.sort_by(|left, right| {
                left.label.len().cmp(&right.label.len()).then_with(|| left.label.cmp(right.label))
            }),
        }

        visible
    }

    /// Records that a module was switched on or off.
    ///
    /// Split out from the handler so the list's behaviour can be tested
    /// without standing up a game context.
    fn note_toggle(&mut self, module: &'static str, label: &'static str, enabled: bool) {
        // Itself, obviously. Anything else that should not appear here says
        // so through its own info, and the handler filters on that before it
        // ever gets this far.
        if module == INFO.id {
            return;
        }

        if enabled {
            self.entries
                .entry(module)
                .or_insert_with(|| Entry { label, shown: 0.0, target: 1.0 })
                .target = 1.0;
        } else if let Some(entry) = self.entries.get_mut(module) {
            entry.target = 0.0;
        }
    }

    /// Steps every entry towards where it should be, dropping finished ones.
    fn advance(&mut self, animate: bool) {
        for entry in self.entries.values_mut() {
            entry.shown = if animate {
                entry.shown + (entry.target - entry.shown) * SLIDE_RATE
            } else {
                entry.target
            };
        }

        self.entries.retain(|_, entry| entry.target > 0.0 || entry.shown > GONE);
    }
}

impl Module for ModuleList {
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
        Some(self.entries.len().to_string())
    }

    fn subscribe(subscriptions: &mut Subscriptions<'_, Self>) {
        // Drawn after everything else so the list sits on top.
        subscriptions.on_at::<RenderEvent>(Priority::LATE);
        // Tracked even while switched off, so switching it back on shows the
        // right list immediately rather than an empty one.
        subscriptions.always::<ModuleToggledEvent>();
    }
}

impl Handles<ModuleToggledEvent> for ModuleList {
    fn handle(&mut self, event: &mut ModuleToggledEvent, _cx: &mut ClientContext<'_>) {
        if !event.announced {
            return;
        }
        self.note_toggle(event.module, event.name, event.enabled);
    }
}

impl Handles<RenderEvent> for ModuleList {
    fn handle(&mut self, _event: &mut RenderEvent, cx: &mut ClientContext<'_>) {
        let animate = self.settings.get(self.animate);
        self.advance(animate);

        let scale = self.settings.get(self.scale);
        let colour = self.settings.get(self.colour);

        let mut surface = Surface::new(cx.renderer(), VIOLENCE);
        surface.without_shadows();

        let viewport = surface.viewport();
        let margin = MARGIN * scale;
        let chip_h = surface.line_height(scale) + PAD_Y * scale * 2.0;
        let stride = chip_h + GAP * scale;

        for (index, entry) in self.ordered().into_iter().enumerate() {
            let shown = entry.shown.clamp(0.0, 1.0);

            // One number fades the whole chip, so no piece of it can be left
            // behind at an alpha of its own.
            surface.with_fade(shown);

            let width = surface.measure(entry.label, scale) + PAD_X * scale * 2.0 + EDGE * scale;
            let y = margin + index as f32 * stride;

            // It arrives from off the right-hand edge, which is the direction
            // it would have come from if it were being pushed on screen.
            let x = viewport.x - margin - width + (1.0 - shown) * SLIDE * scale;
            let chip = Rect::new(x, y, x + width, y + chip_h);

            surface.glass(chip, RADIUS * scale);

            // Short of the full height on purpose: a bar flush with the top
            // and bottom of a rounded chip has square ends where the chip has
            // curves, and the corners it pokes out of are exactly where the
            // eye is looking.
            let reach = chip.height() * 0.56;
            surface.wash_rounded(
                Rect::new(
                    chip.right - EDGE * scale - scale,
                    chip.centre().y - reach * 0.5,
                    chip.right - scale,
                    chip.centre().y + reach * 0.5,
                ),
                EDGE * scale * 0.5,
                colour,
            );
            surface.label_bold_in(
                Vec2::new(chip.left + PAD_X * scale, chip.top + PAD_Y * scale),
                entry.label,
                colour,
                scale,
            );
        }

        // Handed on as it was found: the next module to draw did not ask for
        // this one's fade.
        surface.with_fade(1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_appear_when_a_module_is_switched_on() {
        let mut list = ModuleList::new();
        list.note_toggle("zoom", "Zoom", true);

        assert_eq!(list.entries.len(), 1);
        assert_eq!(list.ordered().len(), 0, "not visible until it has animated in");

        list.advance(false);
        assert_eq!(list.ordered().len(), 1);
    }

    #[test]
    fn an_entry_is_labelled_with_the_display_name() {
        let mut list = ModuleList::new();
        list.note_toggle("module_list_example", "Module List Example", true);
        list.advance(false);

        // The identifier is for the config file; nobody should have to read
        // one off the screen.
        assert_eq!(list.ordered()[0].label, "Module List Example");
    }

    #[test]
    fn entries_are_dropped_once_they_have_animated_out() {
        let mut list = ModuleList::new();
        list.note_toggle("zoom", "Zoom", true);
        list.advance(false);

        list.note_toggle("zoom", "Zoom", false);
        list.advance(false);

        assert!(list.entries.is_empty());
    }

    #[test]
    fn animation_converges_rather_than_snapping() {
        let mut list = ModuleList::new();
        list.note_toggle("zoom", "Zoom", true);

        list.advance(true);
        let first = list.entries["zoom"].shown;
        assert!(first > 0.0 && first < 1.0, "{first}");

        for _ in 0..64 {
            list.advance(true);
        }
        assert!(list.entries["zoom"].shown > 0.99);
    }

    #[test]
    fn the_list_never_shows_itself() {
        let mut list = ModuleList::new();
        list.note_toggle(INFO.id, INFO.name, true);

        assert!(list.entries.is_empty());
    }

    #[test]
    fn ordering_follows_the_setting() {
        let mut list = ModuleList::new();
        for (id, name) in [("b", "bbb"), ("a", "a"), ("c", "cccc")] {
            list.note_toggle(id, name, true);
        }
        list.advance(false);

        list.settings.set(list.ordering, 0);
        let labels: Vec<&str> = list.ordered().iter().map(|entry| entry.label).collect();
        assert_eq!(labels, ["a", "bbb", "cccc"]);

        list.settings.set(list.ordering, 1);
        let labels: Vec<&str> = list.ordered().iter().map(|entry| entry.label).collect();
        assert_eq!(labels, ["cccc", "bbb", "a"]);

        list.settings.set(list.ordering, 2);
        let labels: Vec<&str> = list.ordered().iter().map(|entry| entry.label).collect();
        assert_eq!(labels, ["a", "bbb", "cccc"]);
    }
}
