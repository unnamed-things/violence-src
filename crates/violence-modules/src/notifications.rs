//! Short, quiet acknowledgements that a module changed state.
//!
//! A notice that only appears is a notice you have to be looking at, and the
//! corner of the screen is not where the attention is. So each one both shows
//! and sounds: the card is drawn in the menu's own material with the live
//! shading down its edge, and a note rises for on and falls for off.
//!
//! The card carries its own remaining life along the bottom. Without it a
//! notice simply vanishes at a moment nothing explained, and the eye goes back
//! to look for what it missed.

use std::time::Instant;

use violence_core::input::Key;
use violence_core::math::{Rect, Vec2};
use violence_core::setting::{kind, Handle, SettingGroup};
use violence_framework::{
    Category, ClientContext, Handles, Module, ModuleInfo, ModuleToggledEvent, Priority,
    RenderEvent, Subscriptions,
};
use violence_ui::{sound, Note, Surface, Tone, VIOLENCE};

const INFO: ModuleInfo = ModuleInfo::new(
    "notifications",
    "Notifications",
    "Shows module changes as compact HUD notices.",
    Category::Interface,
)
.bound_to(Key::NONE)
.enabled_by_default();

const CORNERS: &[&str] = &["Top left", "Top right", "Bottom left", "Bottom right"];

/// How long a notice stays on screen, in seconds.
const LIFETIME: f32 = 3.2;

/// How long it takes to arrive and to leave.
const ENTER: f32 = 0.22;
const LEAVE: f32 = 0.20;

/// How many are shown at once. Older ones are dropped rather than queued: a
/// backlog of notices is a thing to read, and this is a thing to glance at.
const MAX_VISIBLE: usize = 4;

/// Breathing room inside a card, before scaling.
const PAD_X: f32 = 11.0;
const PAD_Y: f32 = 7.0;

/// The live-shaded edge down the binding side of a card.
const EDGE: f32 = 2.5;

/// The gap between the name and what happened to it.
const GAP: f32 = 6.0;

/// The thin line along the bottom that runs the notice's life out.
const FUSE: f32 = 1.5;

/// How far a card travels as it arrives, before scaling.
const SLIDE: f32 = 14.0;

/// How round a card's corners are, before scaling.
const RADIUS: f32 = 7.0;

/// How much smaller "enabled" is than the module's name.
const VERB_SCALE: f32 = 0.85;

/// One thing that happened, and when.
#[derive(Debug)]
struct Notice {
    name: &'static str,
    enabled: bool,
    started: Instant,
}

impl Notice {
    fn age(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    /// Whether the notice still has time left to run.
    fn is_alive(&self) -> bool {
        self.age() < LIFETIME
    }

    /// How opaque the notice is, and how far it still has to travel.
    ///
    /// One number for both, because arriving is one movement: a card that
    /// faded on a different curve from the one it slid on would read as two
    /// things happening at once.
    fn arrival(&self) -> f32 {
        let age = self.age();
        let entering = ease_out(age / ENTER);
        let leaving = ease_out((LIFETIME - age) / LEAVE);
        entering.min(leaving)
    }

    /// How much of its life is left, from one down to zero.
    fn remaining(&self) -> f32 {
        1.0 - (self.age() / LIFETIME).clamp(0.0, 1.0)
    }

    /// The word for what happened.
    const fn verb(&self) -> &'static str {
        if self.enabled {
            "enabled"
        } else {
            "disabled"
        }
    }
}

#[derive(Debug)]
pub struct Notifications {
    settings: SettingGroup,
    corner: Handle<kind::Choice>,
    scale: Handle<kind::Decimal>,
    margin: Handle<kind::Integer>,
    volume: Handle<kind::Decimal>,
    notices: Vec<Notice>,
}

impl Default for Notifications {
    fn default() -> Self {
        Self::new()
    }
}

impl Notifications {
    pub fn new() -> Self {
        let mut settings = SettingGroup::new();

        let corner = settings.add_choice("corner", "Corner", "Where notices appear.", CORNERS, 1);
        let scale = settings.add_decimal("scale", "Scale", "Notice size.", 0.5, 0.4..=1.2, 0.05);
        let margin =
            settings.add_integer("margin", "Margin", "Distance from the screen edge.", 5, 0..=64);
        let volume = settings.add_decimal(
            "volume",
            "Volume",
            "How loud the notification sound is. Zero is silent.",
            0.5,
            0.0..=1.0,
            0.05,
        );

        Self { settings, corner, scale, margin, volume, notices: Vec::new() }
    }

    /// Records that a module changed, and sounds the matching note.
    fn push(&mut self, name: &'static str, enabled: bool) {
        self.notices.insert(0, Notice { name, enabled, started: Instant::now() });
        self.notices.truncate(MAX_VISIBLE);

        sound::play(
            if enabled { Note::Rise } else { Note::Fall },
            self.settings.get(self.volume),
        );
    }

    /// Whether the corner in use is one of the bottom two.
    fn at_bottom(&self) -> bool {
        matches!(self.settings.get(self.corner), 2 | 3)
    }

    /// Whether the corner in use is one of the right-hand two.
    fn at_right(&self) -> bool {
        matches!(self.settings.get(self.corner), 1 | 3)
    }
}

impl Module for Notifications {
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
        subscriptions.on::<ModuleToggledEvent>();
        // Drawn last, so a notice lands over whatever else is in that corner.
        subscriptions.on_at::<RenderEvent>(Priority::LATE);
    }
}

impl Handles<ModuleToggledEvent> for Notifications {
    fn handle(&mut self, event: &mut ModuleToggledEvent, _cx: &mut ClientContext<'_>) {
        // Itself, and anything that is its own announcement: a menu appearing
        // has already said it is open, and "Menu enabled" over the top of it is
        // the client talking about itself.
        if event.module == INFO.id || !event.announced {
            return;
        }

        self.push(event.name, event.enabled);
    }
}

impl Handles<RenderEvent> for Notifications {
    fn handle(&mut self, _event: &mut RenderEvent, cx: &mut ClientContext<'_>) {
        self.notices.retain(Notice::is_alive);
        if self.notices.is_empty() {
            return;
        }

        let scale = self.settings.get(self.scale);
        let margin = self.settings.get(self.margin) as f32;
        let bottom = self.at_bottom();
        let right = self.at_right();

        let mut surface = Surface::new(cx.renderer(), VIOLENCE);
        surface.without_shadows();

        let viewport = surface.viewport();
        for (depth, notice) in self.notices.iter().enumerate() {
            let arrival = notice.arrival();
            // Sonner-style stack: the newest card is fully readable, while
            // the two behind it form a compact, deliberately visible history
            // rather than a second column competing for attention.
            let depth_scale = (1.0 - depth as f32 * 0.06).max(0.84);
            let card_scale = scale * depth_scale;
            let card_h = surface.line_height(card_scale) + PAD_Y * card_scale * 2.0;
            let peek = depth as f32 * 11.0 * scale;

            // The whole card at one opacity, with the ones behind it a little
            // further back, so a stack reads as a stack.
            surface.with_fade(arrival * (1.0 - depth as f32 * 0.20));

            let name_width = surface.measure(notice.name, card_scale);
            let verb_width = surface.measure(notice.verb(), card_scale * VERB_SCALE);
            let width =
                EDGE * card_scale + PAD_X * card_scale * 2.0 + name_width + GAP * card_scale + verb_width;

            // Stacked away from the edge it is anchored to, and sliding in
            // from beyond that edge.
            let resting = if bottom {
                viewport.y - margin - card_h + peek
            } else {
                margin - peek
            };
            let y = resting + (1.0 - arrival) * SLIDE * card_scale * if bottom { 1.0 } else { -1.0 };
            let x = if right { viewport.x - margin - width } else { margin };
            let card = Rect::new(x, y, x + width, y + card_h);

            surface.glass(card, RADIUS * card_scale);

            // The edge is on the side the card is flush with, so the accent
            // lands where the eye arrives rather than in the middle of nowhere.
            // Kept short of the card's own height, because a bar with square
            // ends inside rounded corners shows at both of them.
            let reach = card.height() * 0.58;
            let inset = card_scale;
            let edge = if right {
                Rect::new(
                    card.right - EDGE * card_scale - inset,
                    card.centre().y - reach * 0.5,
                    card.right - inset,
                    card.centre().y + reach * 0.5,
                )
            } else {
                Rect::new(
                    card.left + inset,
                    card.centre().y - reach * 0.5,
                    card.left + inset + EDGE * card_scale,
                    card.centre().y + reach * 0.5,
                )
            };
            if notice.enabled {
                surface.live_rounded(edge, EDGE * card_scale * 0.5, 1.0);
            } else {
                surface.round_rect(edge, EDGE * card_scale * 0.5, Tone::Denied);
            }

            let text_x = if right {
                card.left + PAD_X * card_scale
            } else {
                card.left + EDGE * card_scale + PAD_X * card_scale
            };
            let text_y = card.centre().y - surface.line_height(card_scale) * 0.5;

            surface.label_bold(Vec2::new(text_x, text_y), notice.name, Tone::Strong, card_scale);
            surface.label(
                Vec2::new(
                    text_x + name_width + GAP * card_scale,
                    card.centre().y - surface.line_height(card_scale * VERB_SCALE) * 0.5,
                ),
                notice.verb(),
                if notice.enabled { Tone::Accent } else { Tone::Faint },
                card_scale * VERB_SCALE,
            );

            // The fuse: what is left of the notice's life, retreating towards
            // the edge the card is anchored to rather than away from it, so
            // the last of it burns down beside the accent rather than out in
            // the middle of the screen.
            let span = card.width() - (EDGE + RADIUS) * card_scale * 2.0;
            let length = (span * notice.remaining()).max(0.0);
            let top = card.bottom - FUSE * card_scale - card_scale;
            let fuse = if right {
                let end = card.right - (EDGE + RADIUS) * card_scale;
                Rect::new(end - length, top, end, top + FUSE * card_scale)
            } else {
                let start = card.left + (EDGE + RADIUS) * card_scale;
                Rect::new(start, top, start + length, top + FUSE * card_scale)
            };
            surface.live_rounded(fuse, FUSE * card_scale * 0.5, 0.75);
        }

        surface.with_fade(1.0);
    }
}

/// Decelerating over the first unit of `progress`, and flat after it.
fn ease_out(progress: f32) -> f32 {
    1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_arrives_and_then_leaves() {
        let notice = Notice { name: "Zoom", enabled: true, started: Instant::now() };

        // Fresh: on its way in, not yet fully there.
        let arriving = notice.arrival();
        assert!((0.0..1.0).contains(&arriving), "{arriving}");
        assert!(notice.is_alive());
        assert!(notice.remaining() > 0.99);
    }

    #[test]
    // Both quantities are clamped to exactly zero past the end of the notice's
    // life, so that exactness is the assertion rather than an accident.
    #[allow(clippy::float_cmp)]
    fn an_expired_notice_is_neither_alive_nor_visible() {
        let past = std::time::Duration::from_secs_f32(LIFETIME + 0.5);
        let expired = Notice {
            name: "Zoom",
            enabled: true,
            started: Instant::now().checked_sub(past).expect("the clock started long ago"),
        };

        assert!(!expired.is_alive());
        assert_eq!(expired.arrival(), 0.0);
        assert_eq!(expired.remaining(), 0.0);
    }

    #[test]
    fn only_the_newest_few_are_kept() {
        let mut notifications = Notifications::new();
        // Silent, so a test run does not make noise.
        notifications.settings.set(notifications.volume, 0.0);

        for name in ["A", "B", "C", "D", "E", "F"] {
            notifications.push(name, true);
        }

        assert_eq!(notifications.notices.len(), MAX_VISIBLE);
        assert_eq!(notifications.notices[0].name, "F", "newest first");
    }

    #[test]
    fn the_verb_says_which_way_it_went() {
        let on = Notice { name: "Zoom", enabled: true, started: Instant::now() };
        let off = Notice { name: "Zoom", enabled: false, started: Instant::now() };

        assert_eq!(on.verb(), "enabled");
        assert_eq!(off.verb(), "disabled");
    }

    #[test]
    fn each_corner_is_read_as_the_pair_of_edges_it_is() {
        let mut notifications = Notifications::new();

        let corners: Vec<(bool, bool)> = (0..CORNERS.len())
            .map(|corner| {
                notifications.settings.set(notifications.corner, corner);
                (notifications.at_bottom(), notifications.at_right())
            })
            .collect();

        assert_eq!(corners, [(false, false), (false, true), (true, false), (true, true)]);
    }

    #[test]
    fn it_starts_small_and_audible() {
        let notifications = Notifications::new();

        assert!((notifications.settings.get(notifications.scale) - 0.5).abs() < 0.001);
        assert_eq!(notifications.settings.get(notifications.margin), 5);
        assert!(notifications.settings.get(notifications.volume) > 0.0);
    }
}
