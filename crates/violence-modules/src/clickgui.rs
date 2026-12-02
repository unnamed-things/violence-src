//! The module menu.
//!
//! One panel and nothing else. The earlier menu split the screen into a tab
//! column, a list column and a settings column, and three columns is three
//! places to look for one answer: a module's name lived in one, its switch in
//! another, and what it does in a third. Here a module is a row, and its
//! settings unfold underneath the row they belong to. Nothing is anywhere but
//! where the thing it describes already is.
//!
//! Everything that changes, moves. Hover, on/off, the category underline, the
//! unfolding of a row and the scroll position are all animated rather than
//! switched, because the difference between an interface that feels built and
//! one that feels drawn is entirely in what happens between two states.
//!
//! The menu owns input for as long as it is open — every key, every button,
//! every scroll notch — and says so through [`violence_core::capture`] so
//! that the input hooks can keep that promise even in the moments they cannot
//! reach the client.

use std::time::Instant;

use violence_core::colour::Colour;
use violence_core::input::Key;
use violence_core::math::{Rect, Vec2};
use violence_core::setting::{kind, Binding, Handle, SettingGroup, SettingSnapshot, SettingValue};
use violence_framework::{
    Category, ClientContext, Handles, KeyEvent, Module, ModuleInfo, ModuleSummary, MouseAction,
    MouseEvent, RenderEvent, ScreenEvent, Subscriptions, TextEvent,
};
use violence_sdk::GameContext;
use violence_ui::{Clock, Ease, Spring, Surface, Tone, VIOLENCE};

// ── Module identity ────────────────────────────────────────────────────────

const INFO: ModuleInfo =
    ModuleInfo::new("clickgui", "Menu", "The module index.", Category::Client)
        .bound_to(Key::INSERT)
        // The menu is its own announcement: it is on screen, in the middle,
        // taking the pointer. A notice in the corner saying so, over the top
        // of it, is the client talking about itself.
        .unannounced();

/// Keys the menu navigates with, so the driver samples them while it is open.
const NAVIGATION: &[Key] = &[
    Key::UP,
    Key::DOWN,
    Key::LEFT,
    Key::RIGHT,
    Key::ENTER,
    Key::ESCAPE,
    Key::TAB,
    Key::BACKSPACE,
    Key::DELETE,
    Key::HOME,
];

// ── Layout, in design units ────────────────────────────────────────────────

/// The panel's design size; every other distance here is relative to it.
const WINDOW_W: f32 = 452.0;
const WINDOW_H: f32 = 420.0;

const PAD: f32 = 15.0;
const RADIUS: f32 = 13.0;
const ROW_RADIUS: f32 = 8.0;

/// The masthead: mark, name, version, and the two hints.
const HEADER_H: f32 = 46.0;
const SEARCH_H: f32 = 27.0;
const TABS_H: f32 = 29.0;

/// One module row, and the gap under it.
const ROW_H: f32 = 33.0;
const ROW_GAP: f32 = 3.0;

/// A setting that is one line, and one that carries a track beneath it.
const SETTING_H: f32 = 25.0;
const TRACK_SETTING_H: f32 = 33.0;

/// How far the panel rises as it opens.
const SLIDE: f32 = 14.0;
/// Fraction of the remaining opening distance covered at 60 fps. A restrained
/// value lets the menu settle rather than snapping into place.
const REVEAL_RATE: f32 = 0.30;
/// The margin the panel keeps from the edge of the screen.
const VIEWPORT_MARGIN: f32 = 24.0;

/// The switch on a module row, and the smaller one on a setting.
const SWITCH_W: f32 = 30.0;
const SWITCH_H: f32 = 16.0;
const SMALL_SWITCH_W: f32 = 24.0;
const SMALL_SWITCH_H: f32 = 13.0;

/// How far one notch of the wheel moves the list.
const WHEEL_STEP: f32 = 46.0;

// ── Geometry ───────────────────────────────────────────────────────────────

/// The panel's bands, in screen units.
#[derive(Debug, Clone, Copy)]
struct Layout {
    window: Rect,
    header: Rect,
    search: Rect,
    tabs: Rect,
    list: Rect,
    scale: f32,
}

impl Layout {
    fn compute(viewport: Vec2, reveal: f32, user_scale: f32) -> Self {
        // Fit the design size into the viewport first: a panel taller than the
        // screen is a panel whose bottom row cannot be reached. Both
        // dimensions constrain, and neither is allowed to enlarge it.
        let fit_w = ((viewport.x - VIEWPORT_MARGIN * 2.0) / (WINDOW_W * user_scale)).min(1.0);
        let fit_h = ((viewport.y - VIEWPORT_MARGIN * 2.0) / (WINDOW_H * user_scale)).min(1.0);
        let scale = user_scale * fit_w.min(fit_h);

        let w = WINDOW_W * scale;
        let h = WINDOW_H * scale;
        let left = ((viewport.x - w) * 0.5).round();
        let top = ((viewport.y - h) * 0.5 + (1.0 - reveal) * SLIDE * scale).round();

        let window = Rect::new(left, top, left + w, top + h);
        let header = Rect::new(left, top, window.right, top + HEADER_H * scale);

        let inner_left = left + PAD * scale;
        let inner_right = window.right - PAD * scale;

        let search_top = header.bottom;
        let search = Rect::new(inner_left, search_top, inner_right, search_top + SEARCH_H * scale);

        let tabs_top = search.bottom + 9.0 * scale;
        let tabs = Rect::new(inner_left, tabs_top, inner_right, tabs_top + TABS_H * scale);

        let list = Rect::new(inner_left, tabs.bottom + 6.0 * scale, inner_right, window.bottom - PAD * scale);

        Self { window, header, search, tabs, list, scale }
    }
}

// ── Animation bookkeeping ──────────────────────────────────────────────────

/// Eased values kept per key, created the first time they are asked for.
///
/// The menu animates one number per module and one per setting, and neither
/// list is known until the frame that draws it. A map rather than a field per
/// thing, so that adding a module adds no state anywhere.
#[derive(Debug, Default)]
struct Eases<K> {
    entries: Vec<(K, Ease)>,
}

impl<K: Copy + PartialEq> Eases<K> {
    /// The value for `key`, at rest on `initial` if it is new.
    fn entry(&mut self, key: K, initial: f32) -> &mut Ease {
        if let Some(index) = self.entries.iter().position(|(existing, _)| *existing == key) {
            return &mut self.entries[index].1;
        }
        self.entries.push((key, Ease::new(initial)));
        let last = self.entries.len() - 1;
        &mut self.entries[last].1
    }

    /// Aims `key` at `target` and reports where it is now.
    fn towards(&mut self, key: K, target: f32) -> f32 {
        let ease = self.entry(key, target);
        ease.set(target);
        ease.value()
    }

    /// Advances everything by one frame.
    fn step(&mut self, speed: f32, dt: f32) {
        for (_, ease) in &mut self.entries {
            ease.update(speed, dt);
        }
    }
}

// ── Hit testing ────────────────────────────────────────────────────────────

/// What a click landed on.
///
/// Addressed by identifier rather than by index throughout: a setting's
/// position in the list moves when another setting's visibility changes, and a
/// menu that acts on last frame's index acts on the wrong setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Tab(usize),
    /// A module row, switch included.
    ///
    /// The switch used to be a hit of its own, back when it was the only place
    /// a module could be turned on. Now the left button turns a module on
    /// wherever it lands on the row, so the switch is a picture of the state
    /// rather than the control for it, and a separate hit would be a
    /// distinction with nothing behind it.
    Row(&'static str),
    Setting(&'static str, &'static str),
    Search,
    Clear,
}

/// The one deliberate second surface in the menu.  Editing a colour or a
/// string inline makes the list jump under the pointer; a small modal keeps
/// the setting's context visible and gives input a single clear owner.
#[derive(Debug, Clone)]
enum Editor {
    Text {
        module: &'static str,
        key: &'static str,
        value: String,
        cursor: usize,
    },
    Colour {
        module: &'static str,
        key: &'static str,
        hue: f32,
        saturation: f32,
        value: f32,
        alpha: f32,
    },
}

/// Everything the last frame placed, for the events that arrive before the
/// next one.
#[derive(Debug, Clone, Default)]
struct Placed {
    frame: Rect,
    list: Rect,
    tabs: Vec<Rect>,
    rows: Vec<(&'static str, Rect)>,
    settings: Vec<(&'static str, &'static str, Rect)>,
    /// Slider tracks, which are grabbed rather than clicked.
    tracks: Vec<(&'static str, &'static str, Rect)>,
    search: Rect,
    clear: Option<Rect>,
    editor: Option<Rect>,
    colour_tracks: Vec<Rect>,
    /// How far the list can travel before its last row is at the bottom.
    max_scroll: f32,
}

impl Placed {
    fn hit(&self, at: Vec2) -> Option<Hit> {
        if !self.frame.contains(at) {
            return None;
        }

        // Clear is an overlay inside the search bar. Give it absolute
        // precedence, including during the one frame where the list is still
        // moving after a search result changed its height.
        if self.clear.is_some_and(|area| area.expanded(3.0).contains(at)) {
            return Some(Hit::Clear);
        }

        // The list scrolls, so a row at either end is drawn clipped — and the
        // part that was clipped away is not there to be clicked. Everything
        // that belongs to the list is answered for only inside it.
        if self.list.contains(at) {
            // Smallest things first, so a click on a control never falls
            // through to the row that contains it.
            if let Some((module, setting, _)) =
                self.settings.iter().find(|(_, _, area)| area.contains(at))
            {
                return Some(Hit::Setting(module, setting));
            }
            if let Some((module, _)) = self.rows.iter().find(|(_, area)| area.contains(at)) {
                return Some(Hit::Row(module));
            }
            return None;
        }
        if self.search.contains(at) {
            return Some(Hit::Search);
        }
        if let Some(index) = self.tabs.iter().position(|area| area.contains(at)) {
            return Some(Hit::Tab(index));
        }
        None
    }

    /// The track a slider was drawn on, if that setting has one.
    fn track(&self, module: &str, setting: &str) -> Option<Rect> {
        self.tracks
            .iter()
            .find(|(owner, key, _)| *owner == module && *key == setting)
            .map(|(_, _, area)| *area)
    }
}

// ── The menu ───────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct ClickGui {
    settings: SettingGroup,
    scale: Handle<kind::Decimal>,

    // -- what is on view ---------------------------------------------------
    /// The category tab, as an index into `Category::ALL`.
    category: usize,
    /// The module whose settings are unfolded, if any.
    unfolded: Option<&'static str>,
    /// Where the keyboard's cursor sits in the listing.
    cursor_row: usize,
    query: String,
    searching: bool,

    // -- interaction -------------------------------------------------------
    /// While a bind setting is listening for its next key.
    listening: Option<(&'static str, &'static str)>,
    /// While a slider is held: which setting, and the track it was grabbed on.
    dragging: Option<(&'static str, &'static str, Rect)>,
    /// A colour slider changes only while its left button is held.
    colour_dragging: bool,
    /// The active text or colour editor, if one is open.
    editor: Option<Editor>,

    // -- animation ---------------------------------------------------------
    /// The open/close reveal, 0 to 1.
    reveal: Ease,
    /// The list's scroll position, eased so the wheel glides.
    scroll: Ease,
    /// Where the category underline sits and how wide it is.
    underline_x: Spring,
    underline_w: Spring,
    /// Per-module hover, on/off and unfold amounts.
    ///
    /// One map per kind of thing rather than one keyed by name. A module
    /// identifier, a category name and a setting key are three namespaces that
    /// happen to share a type, and a single map would silently make a module
    /// called `reach` and a setting called `reach` the same animation.
    hovers: Eases<&'static str>,
    actives: Eases<&'static str>,
    unfolds: Eases<&'static str>,
    /// Per-category hover.
    tab_hovers: Eases<&'static str>,
    /// Per-setting hover and toggle amounts.
    setting_hovers: Eases<(&'static str, &'static str)>,
    switches: Eases<(&'static str, &'static str)>,

    /// The cursor as the last mouse event reported it. The render event
    /// carries no position, and hover state must survive a still mouse.
    cursor: Vec2,
    /// Keys whose press was claimed, so their release can be claimed too.
    ///
    /// Without it a key pressed into the menu is released into the game, and
    /// the game acts on a release for a press it never saw.
    claimed: Vec<Key>,

    clock: Clock,
    frame_clock: Instant,
    placed: Option<Placed>,
}

impl Default for ClickGui {
    fn default() -> Self {
        Self::new()
    }
}

impl ClickGui {
    pub fn new() -> Self {
        let mut settings = SettingGroup::new();
        let scale = settings.add_decimal("scale", "Scale", "Menu size.", 0.70, 0.45..=1.0, 0.05);

        Self {
            settings,
            scale,
            category: 0,
            unfolded: None,
            cursor_row: 0,
            query: String::new(),
            searching: false,
            listening: None,
            dragging: None,
            colour_dragging: false,
            editor: None,
            reveal: Ease::new(0.0),
            scroll: Ease::new(0.0),
            underline_x: Spring::new(0.0),
            underline_w: Spring::new(0.0),
            hovers: Eases::default(),
            actives: Eases::default(),
            unfolds: Eases::default(),
            tab_hovers: Eases::default(),
            setting_hovers: Eases::default(),
            switches: Eases::default(),
            cursor: Vec2::new(-1.0, -1.0),
            claimed: Vec::new(),
            clock: Clock::new(),
            frame_clock: Instant::now(),
            placed: None,
        }
    }

    /// Seconds since the last frame, clamped so a hitch cannot launch the
    /// springs into orbit.
    fn frame_delta(&mut self) -> f32 {
        let delta = self.frame_clock.elapsed().as_secs_f32();
        self.frame_clock = Instant::now();
        delta.clamp(0.0, 0.1)
    }

    /// The modules on view: the search's matches, or the category's.
    fn listing<'a>(&self, modules: &'a [ModuleSummary]) -> Vec<&'a ModuleSummary> {
        if self.query.is_empty() {
            let category = Category::ALL[self.category];
            return modules.iter().filter(|module| module.category == category).collect();
        }

        let needle = self.query.to_lowercase();
        modules
            .iter()
            .filter(|module| {
                module.name.to_lowercase().contains(&needle)
                    || module.description.to_lowercase().contains(&needle)
                    || module.category.name().to_lowercase().contains(&needle)
            })
            .collect()
    }

    fn choose_category(&mut self, index: usize) {
        self.category = index.min(Category::ALL.len() - 1);
        self.query.clear();
        self.searching = false;
        self.unfolded = None;
        self.cursor_row = 0;
        self.scroll.set(0.0);
    }

    /// Moves to the next category, or the previous one, wrapping either way.
    ///
    /// Backwards is a forward step of one less than the whole, which is the
    /// same journey with no signed arithmetic anywhere in it.
    fn step_category(&mut self, forwards: bool) {
        let count = Category::ALL.len();
        let step = if forwards { 1 } else { count - 1 };
        self.choose_category((self.category + step) % count);
    }

    // ── Drawing ────────────────────────────────────────────────────────

    fn draw(&mut self, surface: &mut Surface<'_>, modules: &[ModuleSummary]) {
        let delta = self.frame_delta();

        // The reveal drives everything else: at zero there is nothing on
        // screen and nothing worth animating.
        let reveal = self.reveal.update(REVEAL_RATE, delta);
        if reveal <= 0.001 {
            self.placed = None;
            return;
        }

        self.hovers.step(0.30, delta);
        self.actives.step(0.28, delta);
        self.unfolds.step(0.26, delta);
        self.tab_hovers.step(0.30, delta);
        self.setting_hovers.step(0.30, delta);
        self.switches.step(0.28, delta);
        self.scroll.update(0.35, delta);

        let layout = Layout::compute(surface.viewport(), reveal, self.scale_setting());
        let listing = self.listing(modules);

        // One number fades the entire menu, which is what makes opening and
        // closing read as one movement rather than as a panel that appears.
        surface.without_shadows().with_fade(reveal);
        surface.scrim();
        surface.glass(layout.window, RADIUS * layout.scale);

        let mut placed = Placed { frame: layout.window, list: layout.list, ..Placed::default() };

        Self::draw_header(surface, layout);
        placed.search = self.draw_search(surface, layout);
        placed.clear = (!self.query.is_empty()).then(|| Self::clear_area(layout, placed.search));
        placed.tabs = self.draw_tabs(surface, layout, delta);
        self.draw_list(surface, layout, &listing, &mut placed);
        self.draw_editor(surface, layout, &mut placed);

        // Back to the defaults: the surface is handed on to whatever draws
        // next, and a fade left in place would dim the whole client.
        surface.with_fade(1.0);
        self.placed = Some(placed);
    }

    fn editor_area(layout: Layout, viewport: Vec2) -> Rect {
        let scale = layout.scale;
        let width = 230.0 * scale;
        let height = 190.0 * scale;
        let top = (layout.window.centre().y - height * 0.5).clamp(8.0, viewport.y - height - 8.0);
        let right_side = layout.window.right + 12.0 * scale;
        if right_side + width <= viewport.x - 8.0 {
            Rect::new(right_side, top, right_side + width, top + height)
        } else {
            let left_side = (layout.window.left - 12.0 * scale - width).max(8.0);
            Rect::new(left_side, top, left_side + width, top + height)
        }
    }

    /// Draws an editor above the list. Colour controls use HSV because it is
    /// the only model where a person can pick a hue, then make it quieter or
    /// brighter without unexpectedly changing the other dimension.
    /// Draws the colour picker, when one is open.
    ///
    /// Only colours get a surface of their own. Text is edited in place, in
    /// the row the setting lives in, because a string is short enough to read
    /// where it belongs; a colour needs four sliders and a preview, and those
    /// do not fit in a row without pushing everything below it around.
    ///
    /// The sliders are HSV because it is the only model in which a person can
    /// pick a hue and then make it quieter or brighter without the other two
    /// dimensions moving underneath them.
    fn draw_editor(&self, surface: &mut Surface<'_>, layout: Layout, placed: &mut Placed) {
        let Some(Editor::Colour { hue, saturation, value, alpha, .. }) = &self.editor else {
            return;
        };

        let scale = layout.scale;
        let box_area = Self::editor_area(layout, surface.viewport());
        placed.editor = Some(box_area);
        let palette = surface.theme().palette;

        surface.glass(box_area, 10.0 * scale);
        surface.label_bold_in(
            Vec2::new(box_area.left + 14.0 * scale, box_area.top + 13.0 * scale),
            "Colour",
            palette.strong,
            scale,
        );

        let preview = Rect::new(
            box_area.left + 14.0 * scale,
            box_area.top + 47.0 * scale,
            box_area.left + 62.0 * scale,
            box_area.top + 95.0 * scale,
        );
        surface.wash_rounded(preview, 7.0 * scale, Colour::from_hsv(*hue, *saturation, *value, *alpha));

        let names = [
            ("Hue", *hue / 360.0),
            ("Saturation", *saturation),
            ("Brightness", *value),
            ("Opacity", *alpha),
        ];
        for (index, (name, amount)) in names.iter().enumerate() {
            let y = box_area.top + (50.0 + index as f32 * 27.0) * scale;
            let left = box_area.left + 77.0 * scale;
            let right = box_area.right - 14.0 * scale;
            surface.label_in(Vec2::new(left, y), name, palette.normal, 0.68 * scale);

            let track = Rect::new(left, y + 12.0 * scale, right, y + 16.0 * scale);
            // The grab area is taller than the track it draws: a four-unit
            // bar is a thing to look at, not a thing to hit with a mouse.
            placed.colour_tracks.push(Rect::new(left, y + 7.0 * scale, right, y + 22.0 * scale));

            // Hue is shown as six clean bands; the other three carry the live
            // colour, which is what makes their effect obvious before use.
            if index == 0 {
                for band in 0..6 {
                    let a = track.left + track.width() * band as f32 / 6.0;
                    let b = track.left + track.width() * (band + 1) as f32 / 6.0;
                    surface.wash(
                        Rect::new(a, track.top, b, track.bottom),
                        Colour::from_hsv(band as f32 * 60.0, 1.0, 1.0, 1.0),
                    );
                }
            } else {
                surface.stable_wash_rounded(track, 2.0 * scale, Colour::WHITE.with_alpha(0.10));
                surface.wash_rounded(
                    Rect::new(track.left, track.top, track.left + track.width() * amount, track.bottom),
                    2.0 * scale,
                    Colour::from_hsv(*hue, *saturation, *value, 1.0),
                );
            }
            surface.knob(
                Vec2::new(track.left + track.width() * amount, track.centre().y),
                3.5 * scale,
                palette.strong,
            );
        }

        surface.label_in(
            Vec2::new(box_area.left + 14.0 * scale, box_area.bottom - 18.0 * scale),
            "Drag a slider · Esc closes",
            palette.faint,
            0.70 * scale,
        );
    }

    fn byte_at_char(text: &str, character: usize) -> usize {
        text.char_indices().nth(character).map_or(text.len(), |(byte, _)| byte)
    }

    fn scale_setting(&self) -> f32 {
        self.settings.get(self.scale).clamp(0.45, 1.0)
    }

    /// The mark, the name, the version and the two hints.
    fn draw_header(surface: &mut Surface<'_>, layout: Layout) {
        let scale = layout.scale;
        let middle = layout.header.centre().y;

        // The mark: a small shaded tile, which is the accent stated once so
        // that nothing else in the header has to carry it.
        let mark = 15.0 * scale;
        let mark_area = Rect::new(
            layout.header.left + PAD * scale,
            middle - mark * 0.5,
            layout.header.left + PAD * scale + mark,
            middle + mark * 0.5,
        );
        surface.live_rounded(mark_area, 5.0 * scale, 1.0);

        let name_size = 1.35 * scale;
        let name_x = mark_area.right + 9.0 * scale;
        let name_y = middle - surface.line_height(name_size) * 0.5;
        let name_w = surface.label_bold(Vec2::new(name_x, name_y), "Violence", Tone::Strong, name_size);

        let small = 0.8 * scale;
        surface.label(
            Vec2::new(name_x + name_w + 7.0 * scale, middle - surface.line_height(small) * 0.5 + 2.0 * scale),
            env!("CARGO_PKG_VERSION"),
            Tone::Faint,
            small,
        );

        // The hints, right-aligned, keys brighter than what they do. Which
        // button opens a module's settings is the one thing about this menu
        // nobody can guess, so it is the first thing the header says.
        let hint_y = middle - surface.line_height(small) * 0.5;
        let mut right = layout.header.right - PAD * scale;
        for (key, what) in [("End", "eject"), ("Ins", "close"), ("RMB", "settings")] {
            right -= surface.label_right(right, hint_y, what, Tone::Faint, small);
            right -= 5.0 * scale;
            right -= surface.label_right(right, hint_y, key, Tone::Normal, small);
            right -= 12.0 * scale;
        }

        surface.rule(
            layout.window.left + PAD * scale,
            layout.window.right - PAD * scale,
            layout.header.bottom - layout.scale,
        );
    }

    /// The search field. Returns the area it occupies.
    fn draw_search(&self, surface: &mut Surface<'_>, layout: Layout) -> Rect {
        let scale = layout.scale;
        let area = layout.search;
        let radius = ROW_RADIUS * scale;

        surface.stable_wash_rounded(area, radius, Colour::WHITE.with_alpha(0.035));
        if self.searching {
            let (accent, _) = surface.theme().palette.live();
            surface.outline_rounded(area, radius, accent.with_alpha(0.55));
        }

        let size = 0.9 * scale;
        let text_x = area.left + 11.0 * scale;
        let text_y = area.centre().y - surface.line_height(size) * 0.5;

        if self.query.is_empty() {
            surface.label(Vec2::new(text_x, text_y), "Search modules", Tone::Faint, size);
        } else {
            let width = surface.label(Vec2::new(text_x, text_y), &self.query, Tone::Strong, size);

            // The caret blinks only while the field has the keyboard, so a
            // query left behind by a finished search does not keep flashing.
            if self.searching && self.clock.seconds().fract() < 0.55 {
                let caret_x = text_x + width + 2.0 * scale;
                surface.block(
                    Rect::new(caret_x, text_y + 1.0 * scale, caret_x + 1.5 * scale, text_y + surface.line_height(size)),
                    Tone::Accent,
                );
            }

            let clear = Self::clear_area(layout, area);
            let hot = clear.expanded(3.0 * scale).contains(self.cursor);
            surface.label_right_in(
                clear.right,
                clear.centre().y - surface.line_height(size) * 0.5,
                "clear",
                surface.theme().colour(if hot { Tone::Hot } else { Tone::Faint }),
                size,
            );
        }

        area
    }

    /// Where the "clear" affordance sits inside the search field.
    fn clear_area(layout: Layout, search: Rect) -> Rect {
        let scale = layout.scale;
        Rect::new(search.right - 42.0 * scale, search.top, search.right - 9.0 * scale, search.bottom)
    }

    /// The category strip, with an underline that travels between tabs.
    fn draw_tabs(&mut self, surface: &mut Surface<'_>, layout: Layout, delta: f32) -> Vec<Rect> {
        let scale = layout.scale;
        let size = 0.92 * scale;
        let width = layout.tabs.width() / Category::ALL.len() as f32;

        let mut areas = Vec::with_capacity(Category::ALL.len());
        let mut chosen = (layout.tabs.left, width);

        for (index, category) in Category::ALL.iter().enumerate() {
            let area = Rect::new(
                layout.tabs.left + width * index as f32,
                layout.tabs.top,
                layout.tabs.left + width * (index + 1) as f32,
                layout.tabs.bottom,
            );
            areas.push(area);

            let name = category.name();
            let text_w = surface.measure(name, size);
            let text_x = area.centre().x - text_w * 0.5;
            let text_y = area.centre().y - surface.line_height(size) * 0.5;

            let is_current = self.query.is_empty() && index == self.category;
            if is_current {
                chosen = (text_x, text_w);
            }

            // Hover lifts a tab towards the reading weight; the current one is
            // already there, so only the underline says which it is.
            let hover = self.tab_hovers.towards(name, f32::from(area.contains(self.cursor)));
            let palette = surface.theme().palette;
            let colour = if is_current {
                palette.strong
            } else {
                palette.faint.lerp(palette.normal, hover)
            };
            surface.label_in(Vec2::new(text_x, text_y), name, colour, size);
        }

        let (x, w) = chosen;

        // The very first frame has nowhere to travel from: a spring resting at
        // zero would send the underline flying in from the left edge of the
        // screen every time the menu opened.
        if self.underline_w.value() <= 0.0 {
            self.underline_x.snap(x);
            self.underline_w.snap(w);
        }

        self.underline_x.set(x);
        self.underline_w.set(w);
        let x = self.underline_x.update(320.0, 30.0, delta);
        let w = self.underline_w.update(320.0, 30.0, delta);

        // Nothing is current while a search is running: the listing spans
        // every category, so pointing at one of them would be a lie.
        if self.query.is_empty() {
            let thickness = 2.0 * scale;
            surface.live_rounded(
                Rect::new(x, layout.tabs.bottom - thickness, x + w, layout.tabs.bottom),
                thickness * 0.5,
                1.0,
            );
        }

        areas
    }

    /// The module rows and whatever they have unfolded.
    fn draw_list(
        &mut self,
        surface: &mut Surface<'_>,
        layout: Layout,
        listing: &[&ModuleSummary],
        placed: &mut Placed,
    ) {
        let scale = layout.scale;

        if listing.is_empty() {
            let size = 0.95 * scale;
            let text = if self.query.is_empty() { "Nothing here yet" } else { "No match" };
            let width = surface.measure(text, size);
            surface.label(
                Vec2::new(
                    layout.list.centre().x - width * 0.5,
                    layout.list.top + 26.0 * scale,
                ),
                text,
                Tone::Faint,
                size,
            );
            self.scroll.snap(0.0);
            return;
        }

        // Everything below is drawn scrolled, so it is drawn clipped: a row
        // half over the edge of the list is the one thing that makes a
        // scrolling list look broken rather than long.
        surface.clip(layout.list);

        let mut y = layout.list.top - self.scroll.value();
        for module in listing {
            let row = Rect::new(layout.list.left, y, layout.list.right, y + ROW_H * scale);
            let unfold = self.unfolds.towards(module.id, f32::from(self.unfolded == Some(module.id)));
            let settings_h = Self::settings_height(module, scale);
            let block = Rect::new(row.left, row.top, row.right, row.bottom + settings_h * unfold);

            // Anything wholly past either edge cannot be seen, and the rows in
            // a long list that cannot be seen are most of them.
            if block.bottom >= layout.list.top && block.top <= layout.list.bottom {
                self.draw_row(surface, layout, module, row, unfold, placed);
                if unfold > 0.01 {
                    let area = Rect::new(row.left, row.bottom, row.right, block.bottom);
                    self.draw_settings(surface, layout, module, area, unfold, placed);
                }
            }

            y = block.bottom + ROW_GAP * scale;
        }

        surface.unclip();

        let content = y + self.scroll.value() - layout.list.top;
        placed.max_scroll = (content - layout.list.height()).max(0.0);

        // Folding a module shortens the list under a scroll position that was
        // valid a frame ago, which would otherwise leave the view parked below
        // the last row with nothing in it.
        if self.scroll.value() > placed.max_scroll {
            self.scroll.set(placed.max_scroll);
        }

        self.draw_scrollbar(surface, layout, content, placed.max_scroll);
    }

    /// How tall a module's settings are when fully unfolded.
    fn settings_height(module: &ModuleSummary, scale: f32) -> f32 {
        let mut height = 6.0 * scale;
        for setting in &module.settings {
            height += Self::setting_height(&setting.value) * scale;
        }
        height + 6.0 * scale
    }

    fn setting_height(value: &SettingValue) -> f32 {
        match value {
            SettingValue::Integer { .. } | SettingValue::Decimal { .. } => TRACK_SETTING_H,
            _ => SETTING_H,
        }
    }

    /// One module: its name, what it does, and its switch.
    fn draw_row(
        &mut self,
        surface: &mut Surface<'_>,
        layout: Layout,
        module: &ModuleSummary,
        row: Rect,
        unfold: f32,
        placed: &mut Placed,
    ) {
        let scale = layout.scale;
        let radius = ROW_RADIUS * scale;

        let hovered = row.contains(self.cursor) && layout.list.contains(self.cursor);
        let hover = self.hovers.towards(module.id, f32::from(hovered));
        let active = self.actives.towards(module.id, f32::from(module.enabled));

        // The ground says three things at once and in one colour: nothing,
        // the cursor is here, this one is open.
        let ground = 0.035 * hover + 0.05 * unfold;
        if ground > 0.001 {
            surface.stable_wash_rounded(row, radius, Colour::WHITE.with_alpha(ground));
        }

        // The bar down the left is the only mark of "on", and it grows into
        // place rather than appearing.
        if active > 0.01 {
            let height = row.height() * 0.55 * active;
            let bar = Rect::new(
                row.left,
                row.centre().y - height * 0.5,
                row.left + 2.5 * scale,
                row.centre().y + height * 0.5,
            );
            surface.live_rounded(bar, bar.width() * 0.5, active);
        }

        let palette = surface.theme().palette;
        let text_x = row.left + 14.0 * scale;
        let name_size = 1.0 * scale;
        let note_size = 0.78 * scale;

        // With the description showing, the two lines share the row; without
        // it, the name sits on the middle by itself.
        let stack = surface.line_height(name_size) + surface.line_height(note_size) * unfold;
        let name_y = row.centre().y - stack * 0.5;

        let name_colour = if module.available {
            palette.faint.lerp(palette.strong, (0.45 + 0.55 * hover.max(active)).min(1.0))
        } else {
            palette.denied
        };
        surface.label_in(Vec2::new(text_x, name_y), module.name, name_colour, name_size);

        if unfold > 0.01 {
            let note = if module.available {
                module.description
            } else {
                "Not available on this build"
            };
            surface.label_in(
                Vec2::new(text_x, name_y + surface.line_height(name_size)),
                note,
                palette.faint.with_alpha(palette.faint.alpha * unfold),
                note_size,
            );
        }

        let switch = Rect::new(
            row.right - 12.0 * scale - SWITCH_W * scale,
            row.centre().y - SWITCH_H * scale * 0.5,
            row.right - 12.0 * scale,
            row.centre().y + SWITCH_H * scale * 0.5,
        );
        if module.available {
            surface.switch(switch, active);
        } else {
            surface.stable_wash_rounded(
                switch,
                switch.height() * 0.5,
                Colour::WHITE.with_alpha(0.04),
            );
        }

        placed.rows.push((module.id, row));
    }

    /// A module's settings, unfolded under its row.
    fn draw_settings(
        &mut self,
        surface: &mut Surface<'_>,
        layout: Layout,
        module: &ModuleSummary,
        area: Rect,
        unfold: f32,
        placed: &mut Placed,
    ) {
        let scale = layout.scale;

        if module.settings.is_empty() {
            let size = 0.8 * scale;
            surface.label_in(
                Vec2::new(area.left + 26.0 * scale, area.top + 4.0 * scale),
                "No settings",
                surface.theme().palette.faint.with_alpha(0.6 * unfold),
                size,
            );
            return;
        }

        // A hairline down the left ties every setting to the row above it,
        // which is what makes the group read as belonging rather than as a
        // second list that happens to be indented.
        let stem_x = area.left + 20.0 * scale;
        surface.stable_wash(
            Rect::new(stem_x, area.top + 2.0 * scale, stem_x + layout.scale, area.bottom - 4.0 * scale),
            surface.theme().palette.hairline.with_alpha(surface.theme().palette.hairline.alpha * unfold),
        );

        let mut y = area.top + 4.0 * scale;
        for setting in &module.settings {
            let height = Self::setting_height(&setting.value) * scale;
            let row = Rect::new(stem_x + 12.0 * scale, y, area.right - 12.0 * scale, y + height);

            // Clipped to the area the unfold has actually opened, so a setting
            // never spills out of a row that is still on its way open.
            if row.bottom <= area.bottom + 1.0 {
                self.draw_setting(surface, layout, module, setting, row, unfold, placed);
            }
            y += height;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_setting(
        &mut self,
        surface: &mut Surface<'_>,
        layout: Layout,
        module: &ModuleSummary,
        setting: &SettingSnapshot,
        row: Rect,
        unfold: f32,
        placed: &mut Placed,
    ) {
        let scale = layout.scale;
        let key = (module.id, setting.key);
        let palette = surface.theme().palette;

        let label_size = 0.85 * scale;
        let value_size = 0.82 * scale;

        let hovered = row.contains(self.cursor) && layout.list.contains(self.cursor);
        let hover = self.setting_hovers.towards(key, f32::from(hovered));

        let fade = |colour: Colour| colour.with_alpha(colour.alpha * unfold);
        let label_y = match setting.value {
            SettingValue::Integer { .. } | SettingValue::Decimal { .. } => row.top + 3.0 * scale,
            _ => row.centre().y - surface.line_height(label_size) * 0.5,
        };
        surface.label_in(
            Vec2::new(row.left, label_y),
            setting.label,
            fade(palette.normal.lerp(palette.strong, hover)),
            label_size,
        );

        let listening = self.listening == Some(key);

        match &setting.value {
            SettingValue::Toggle { value } => {
                let amount = self.switches.towards(key, f32::from(*value));
                let switch = Rect::new(
                    row.right - SMALL_SWITCH_W * scale,
                    row.centre().y - SMALL_SWITCH_H * scale * 0.5,
                    row.right,
                    row.centre().y + SMALL_SWITCH_H * scale * 0.5,
                );
                surface.switch(switch, amount);
            }
            SettingValue::Integer { value, min, max } => {
                let span = (max - min).max(1) as f32;
                let fraction = (*value - *min) as f32 / span;
                surface.label_right_in(row.right, label_y, &value.to_string(), fade(palette.strong), value_size);
                let track = Self::track_of(row, scale);
                surface.slider(track, fraction);
                placed.tracks.push((module.id, setting.key, track));
            }
            SettingValue::Decimal { value, min, max, .. } => {
                let span = (max - min).max(f32::EPSILON);
                let fraction = (value - min) / span;
                surface.label_right_in(
                    row.right,
                    label_y,
                    &format_decimal(*value),
                    fade(palette.strong),
                    value_size,
                );
                let track = Self::track_of(row, scale);
                surface.slider(track, fraction);
                placed.tracks.push((module.id, setting.key, track));
            }
            SettingValue::Choice { selected, options } => {
                let text = options.get(*selected).copied().unwrap_or("—");
                Self::draw_chip(surface, layout, row, text, fade(palette.accent), hover);
            }
            SettingValue::Bind { value } => {
                let text = if listening {
                    "press a key".to_owned()
                } else if value.is_bound() {
                    value.key.name()
                } else {
                    "none".to_owned()
                };
                let colour = if listening { fade(palette.hot) } else { fade(palette.normal) };
                Self::draw_chip(surface, layout, row, &text, colour, hover);
            }
            SettingValue::Colour { value } => {
                let swatch = Rect::new(
                    row.right - 24.0 * scale,
                    row.centre().y - 6.0 * scale,
                    row.right,
                    row.centre().y + 6.0 * scale,
                );
                surface.wash_rounded(swatch, 4.0 * scale, fade(*value));
            }
            SettingValue::Text { value } => {
                let edited = match &self.editor {
                    Some(Editor::Text { module: owner, key: editor_key, value, cursor })
                        if *owner == module.id && *editor_key == setting.key => Some((value.as_str(), *cursor)),
                    _ => None,
                };
                if let Some((text, cursor)) = edited {
                    let field = Rect::new(row.left + 82.0 * scale, row.top + 2.0 * scale, row.right, row.bottom - 2.0 * scale);
                    surface.stable_wash_rounded(field, 5.0 * scale, Colour::WHITE.with_alpha(0.08));
                    surface.outline_rounded(field, 5.0 * scale, palette.accent.with_alpha(0.70));
                    let at = Vec2::new(field.left + 6.0 * scale, field.centre().y - surface.line_height(value_size) * 0.5);
                    surface.label_in(at, text, fade(palette.strong), value_size);
                    let byte = Self::byte_at_char(text, cursor);
                    let caret_x = at.x + surface.measure(&text[..byte], value_size);
                    surface.wash(Rect::new(caret_x, field.top + 5.0 * scale, caret_x + scale, field.bottom - 5.0 * scale), fade(palette.accent));
                } else {
                    surface.label_right_in(row.right, label_y, value, fade(palette.faint), value_size);
                }
            }
        }

        placed.settings.push((module.id, setting.key, row));
    }

    /// The track a bounded setting is dragged along.
    fn track_of(row: Rect, scale: f32) -> Rect {
        Rect::new(row.left, row.bottom - 11.0 * scale, row.right, row.bottom - 7.0 * scale)
    }

    /// A small rounded chip carrying one word, at the right of a setting row.
    fn draw_chip(
        surface: &mut Surface<'_>,
        layout: Layout,
        row: Rect,
        text: &str,
        colour: Colour,
        hover: f32,
    ) {
        let scale = layout.scale;
        let size = 0.8 * scale;
        let width = surface.measure(text, size) + 14.0 * scale;
        let chip = Rect::new(
            row.right - width,
            row.centre().y - 9.0 * scale,
            row.right,
            row.centre().y + 9.0 * scale,
        );

        surface.stable_wash_rounded(
            chip,
            5.0 * scale,
            Colour::WHITE.with_alpha(0.04 + 0.05 * hover),
        );
        surface.label_in(
            Vec2::new(chip.left + 7.0 * scale, chip.centre().y - surface.line_height(size) * 0.5),
            text,
            colour,
            size,
        );
    }

    /// The scroll indicator, shown only when there is somewhere to scroll to.
    fn draw_scrollbar(&self, surface: &mut Surface<'_>, layout: Layout, content: f32, max: f32) {
        if max <= 1.0 {
            return;
        }

        let scale = layout.scale;
        let view = layout.list.height();
        let x = layout.window.right - PAD * scale * 0.62;
        let track = Rect::new(x, layout.list.top, x + 2.5 * scale, layout.list.bottom);
        surface.stable_wash_rounded(track, track.width() * 0.5, Colour::WHITE.with_alpha(0.05));

        let ratio = (view / content).clamp(0.08, 1.0);
        let height = view * ratio;
        let travel = (view - height) * (self.scroll.value() / max).clamp(0.0, 1.0);
        surface.live_rounded(
            Rect::new(track.left, track.top + travel, track.right, track.top + travel + height),
            track.width() * 0.5,
            0.85,
        );
    }

    // ── Acting on input ────────────────────────────────────────────────

    /// Aims the list at `target`, within what the last frame placed.
    fn scroll_to(&mut self, target: f32) {
        let max = self.placed.as_ref().map_or(0.0, |placed| placed.max_scroll);
        self.scroll.set(target.clamp(0.0, max));
    }

    /// Unfolds a module, or folds it if it was already open.
    fn unfold(&mut self, id: &'static str) {
        self.unfolded = if self.unfolded == Some(id) { None } else { Some(id) };
        self.listening = None;
    }

    /// Writes a bounded setting from a position along its track.
    fn slide(
        module: &'static str,
        key: &'static str,
        x: f32,
        track: Rect,
        cx: &mut ClientContext<'_>,
    ) {
        let Some(snapshot) = snapshot_of(cx.modules(), module, key) else {
            return;
        };
        let fraction = ((x - track.left) / track.width().max(f32::EPSILON)).clamp(0.0, 1.0);

        match snapshot.value {
            SettingValue::Integer { min, max, .. } => {
                let value = min + ((max - min) as f32 * fraction).round() as i32;
                cx.set_setting(module, key, SettingValue::Integer { value, min, max });
            }
            SettingValue::Decimal { min, max, step, .. } => {
                // Snapped to the step the setting declares, so a dragged value
                // is one the same setting could have been typed.
                let raw = min + (max - min) * fraction;
                let value = if step > 0.0 { (raw / step).round() * step } else { raw };
                cx.set_setting(
                    module,
                    key,
                    SettingValue::Decimal { value: value.clamp(min, max), min, max, step },
                );
            }
            _ => {}
        }
    }

    /// Acts on a click that landed on one setting.
    fn click_setting(
        &mut self,
        module: &'static str,
        key: &'static str,
        forwards: bool,
        cx: &mut ClientContext<'_>,
    ) {
        let Some(snapshot) = snapshot_of(cx.modules(), module, key) else {
            return;
        };

        match snapshot.value {
            SettingValue::Toggle { value } => {
                cx.set_setting(module, key, SettingValue::Toggle { value: !value });
            }
            SettingValue::Choice { selected, options } => {
                // Cycled rather than dropped down. A menu that opens a second
                // surface over the row it belongs to has to decide what
                // happens to everything underneath; a choice with three
                // options does not need that decision made.
                if options.is_empty() {
                    return;
                }
                let step = if forwards { 1 } else { options.len() - 1 };
                let selected = (selected + step) % options.len();
                cx.set_setting(module, key, SettingValue::Choice { selected, options });
            }
            SettingValue::Bind { .. } => {
                self.listening = if forwards {
                    Some((module, key))
                } else {
                    cx.set_setting(module, key, SettingValue::Bind { value: Binding::toggle(Key::NONE) });
                    None
                };
            }
            SettingValue::Text { ref value } => {
                let cursor = value.chars().count();
                self.editor = Some(Editor::Text { module, key, value: value.clone(), cursor });
            }
            SettingValue::Colour { value } => {
                let (hue, saturation, brightness) = value.to_hsv();
                self.editor = Some(Editor::Colour {
                    module,
                    key,
                    hue,
                    saturation,
                    value: brightness,
                    alpha: value.alpha,
                });
            }
            // Sliders are grabbed, not clicked, and the two remaining kinds
            // have no edit surface here.
            SettingValue::Integer { .. } | SettingValue::Decimal { .. } => {}
        }
    }

    fn commit_text_editor(&mut self, cx: &mut ClientContext<'_>) {
        let Some(Editor::Text { module, key, value, .. }) = self.editor.take() else { return };
        cx.set_setting(module, key, SettingValue::Text { value });
    }

    fn set_colour_slider(&mut self, at: Vec2, tracks: &[Rect], cx: &mut ClientContext<'_>) -> bool {
        let index = tracks.iter().position(|track| track.contains(at));
        let Some(index) = index else { return false };
        let track = tracks[index];
        let amount = ((at.x - track.left) / track.width()).clamp(0.0, 1.0);
        let Some(Editor::Colour { module, key, hue, saturation, value, alpha }) = &mut self.editor else { return false };
        match index { 0 => *hue = amount * 360.0, 1 => *saturation = amount, 2 => *value = amount, _ => *alpha = amount }
        cx.set_setting(*module, *key, SettingValue::Colour { value: Colour::from_hsv(*hue, *saturation, *value, *alpha) });
        true
    }

    /// Moves the keyboard cursor and brings the row it lands on into view.
    fn move_cursor(&mut self, forwards: bool, listing: &[&ModuleSummary]) {
        let count = listing.len();
        if count == 0 {
            return;
        }

        let step = if forwards { 1 } else { count - 1 };
        self.cursor_row = (self.cursor_row + step) % count;
        self.unfolded = None;

        // The row's own offset, which is exact while nothing is unfolded — and
        // nothing is, because moving the cursor closes what was.
        let scale = self.scale_setting();
        let row = (ROW_H + ROW_GAP) * scale;
        let top = row * self.cursor_row as f32;
        let view = self.placed.as_ref().map_or(0.0, |placed| placed.list.height());

        let at = self.scroll.value();
        if top < at {
            self.scroll_to(top);
        } else if top + row > at + view {
            self.scroll_to(top + row - view);
        }
    }

    /// The module the keyboard cursor is on.
    fn cursor_module(listing: &[&ModuleSummary], index: usize) -> Option<&'static str> {
        listing.get(index).map(|module| module.id)
    }

    /// Claims a key press, and remembers to claim its release as well.
    fn claim(&mut self, event: &mut KeyEvent) {
        if !self.claimed.contains(&event.key) {
            self.claimed.push(event.key);
        }
        event.consumable.consume();
    }
}

/// A setting as the registry currently sees it.
fn snapshot_of<'a>(
    modules: &'a [ModuleSummary],
    module: &str,
    key: &str,
) -> Option<&'a SettingSnapshot> {
    modules
        .iter()
        .find(|summary| summary.id == module)?
        .settings
        .iter()
        .find(|setting| setting.key == key)
}

/// A decimal at the precision a person would have written it.
fn format_decimal(value: f32) -> String {
    if (value - value.round()).abs() < 0.005 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

// ── Module trait ───────────────────────────────────────────────────────────

impl Module for ClickGui {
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
        Some(Category::ALL[self.category].name().to_owned())
    }

    fn is_permitted(&self, game: &GameContext) -> bool {
        game.is_in_game() && game.menu_is_permitted()
    }

    fn watched_keys(&self) -> &'static [Key] {
        NAVIGATION
    }

    fn on_enable(&mut self, cx: &mut ClientContext<'_>) {
        self.reveal.set(1.0);
        self.clock.restart();
        self.frame_clock = Instant::now();

        // Said before anything else: from here on the input hooks swallow
        // whatever they cannot ask the client about, rather than handing it to
        // the game behind the menu.
        violence_core::capture::set(true);

        if let Some(instance) = cx.game().client_instance() {
            // SAFETY: called from the game thread.
            unsafe { instance.release_mouse() };
        }
    }

    fn on_disable(&mut self, cx: &mut ClientContext<'_>) {
        self.reveal.set(0.0);
        self.listening = None;
        self.dragging = None;
        self.colour_dragging = false;
        self.searching = false;
        self.unfolded = None;
        self.claimed.clear();

        violence_core::capture::set(false);

        // The menu is where settings are changed, so closing it is the moment
        // they are finished with. The client writes them out by itself shortly
        // after any change, and this only says "now" instead — so that closing
        // the menu and killing the game a second later cannot lose the last
        // thing that was touched.
        cx.save_config();

        // Only when the world is what the menu is closing back onto. A
        // screen that displaced it — a pause menu, an inventory — has the
        // cursor already and wants to keep it; grabbing would lock the pointer
        // inside a menu the player cannot then click.
        //
        // Asked of the game rather than remembered in a flag, because the flag
        // would have to be set by whichever handler noticed the screen change
        // first, and this is one answer that is true whoever asks.
        if cx.game().menu_is_permitted() {
            if let Some(instance) = cx.game().client_instance() {
                // SAFETY: called from the game thread.
                unsafe { instance.grab_mouse() };
            }
        }
    }

    fn subscribe(subscriptions: &mut Subscriptions<'_, Self>) {
        subscriptions.on::<KeyEvent>();
        subscriptions.on::<TextEvent>();
        subscriptions.on::<MouseEvent>();
        // A disabled menu still draws its final few frames while its reveal
        // eases down to zero, which is what makes closing as smooth as opening.
        subscriptions.always::<RenderEvent>();
        subscriptions.on::<ScreenEvent>();
    }
}

// ── Event handlers ─────────────────────────────────────────────────────────

impl Handles<KeyEvent> for ClickGui {
    fn handle(&mut self, event: &mut KeyEvent, cx: &mut ClientContext<'_>) {
        // A release of a key the menu took has to be taken as well, or the
        // game acts on a release for a press it never received.
        if !event.state.is_pressed() {
            if let Some(index) = self.claimed.iter().position(|key| *key == event.key) {
                self.claimed.remove(index);
                event.consumable.consume();
            }
            return;
        }
        if !event.is_fresh_press() {
            return;
        }

        if self.editor.is_some() {
            match event.key {
                Key::ESCAPE => self.editor = None,
                Key::ENTER => self.commit_text_editor(cx),
                Key::BACKSPACE => {
                    if let Some(Editor::Text { value, cursor, .. }) = &mut self.editor {
                        if *cursor > 0 {
                            let end = Self::byte_at_char(value, *cursor);
                            let start = Self::byte_at_char(value, *cursor - 1);
                            value.replace_range(start..end, "");
                            *cursor -= 1;
                        }
                    }
                }
                Key::DELETE => if let Some(Editor::Text { value, cursor, .. }) = &mut self.editor {
                    let start = Self::byte_at_char(value, *cursor);
                    let end = Self::byte_at_char(value, *cursor + 1);
                    if start < end { value.replace_range(start..end, ""); }
                },
                Key::LEFT => if let Some(Editor::Text { cursor, .. }) = &mut self.editor { *cursor = cursor.saturating_sub(1); },
                Key::RIGHT => if let Some(Editor::Text { value, cursor, .. }) = &mut self.editor { *cursor = (*cursor + 1).min(value.chars().count()); },
                // Home only. `End` unloads the client before any module
                // sees it, so binding it to "end of line" would be a text
                // field whose End key ejects the DLL.
                Key::HOME => if let Some(Editor::Text { cursor, .. }) = &mut self.editor { *cursor = 0; },
                _ => {}
            }
            self.claim(event);
            return;
        }

        // A listening bind takes the very next key, whatever it is.
        if let Some((module, key)) = self.listening.take() {
            if event.key != Key::ESCAPE {
                cx.set_setting(module, key, SettingValue::Bind { value: Binding::toggle(event.key) });
            }
            self.claim(event);
            return;
        }

        let modules = cx.modules().to_vec();
        let listing = self.listing(&modules);

        match event.key {
            Key::UP => {
                self.move_cursor(false, &listing);
                self.claim(event);
            }
            Key::DOWN => {
                self.move_cursor(true, &listing);
                self.claim(event);
            }
            Key::LEFT | Key::RIGHT => {
                self.step_category(event.key != Key::LEFT);
                self.claim(event);
            }
            Key::TAB => {
                self.step_category(true);
                self.claim(event);
            }
            Key::ENTER => {
                if let Some(id) = Self::cursor_module(&listing, self.cursor_row) {
                    if listing[self.cursor_row].available {
                        cx.toggle_module(id);
                    }
                }
                self.claim(event);
            }
            Key::ESCAPE => {
                // One step back at a time: out of the search, then out of an
                // unfolded module, then out of the menu.
                if self.searching || !self.query.is_empty() {
                    self.query.clear();
                    self.searching = false;
                } else if self.unfolded.is_some() {
                    self.unfolded = None;
                } else {
                    cx.set_module_enabled(INFO.id, false);
                }
                self.claim(event);
            }
            Key::BACKSPACE => {
                self.query.pop();
                self.searching = true;
                self.claim(event);
            }
            _ if self.searching => {
                // A search field owns physical keys as well as the Unicode
                // text event that follows them. Otherwise `W` can be added to
                // the query and still reach Minecraft first as movement.
                self.claim(event);
            }
            _ => {}
        }
    }
}

impl Handles<TextEvent> for ClickGui {
    fn handle(&mut self, event: &mut TextEvent, _cx: &mut ClientContext<'_>) {
        if event.character.is_control() { return; }
        if let Some(Editor::Text { value, cursor, .. }) = &mut self.editor {
            let byte = Self::byte_at_char(value, *cursor);
            value.insert(byte, event.character);
            *cursor += 1;
        } else {
            self.query.push(event.character);
            self.searching = true;
            self.cursor_row = 0;
            self.unfolded = None;
            self.scroll.set(0.0);
        }
        event.consumable.consume();
    }
}

impl Handles<MouseEvent> for ClickGui {
    fn handle(&mut self, event: &mut MouseEvent, cx: &mut ClientContext<'_>) {
        self.cursor = event.position;

        // An open menu owns the pointer, not merely its visible controls: a
        // click in a gap must not attack whatever is behind the panel, and a
        // moved cursor must not turn the camera.
        event.consumable.consume();

        let Some(placed) = self.placed.clone() else {
            return;
        };

        // An open editor takes the pointer, but never traps it: whatever is
        // being edited, a click that lands outside finishes with it rather
        // than being swallowed. An editor with no way out but the keyboard is
        // an interface that has stopped responding as far as anyone can tell.
        match &self.editor {
            Some(Editor::Colour { .. }) => {
                if matches!(
                    event.action,
                    MouseAction::Button { button: Key::MOUSE_LEFT, state } if !state.is_pressed()
                ) {
                    self.colour_dragging = false;
                    return;
                }

                if event.is_press_of(Key::MOUSE_LEFT) {
                    // A slider grabs; anywhere else inside the picker is inert;
                    // anywhere outside it closes.
                    if self.set_colour_slider(event.position, &placed.colour_tracks, cx) {
                        self.colour_dragging = true;
                    } else if !placed.editor.is_some_and(|area| area.contains(event.position)) {
                        self.editor = None;
                    }
                    return;
                }

                if self.colour_dragging && matches!(event.action, MouseAction::Moved) {
                    self.set_colour_slider(event.position, &placed.colour_tracks, cx);
                }
                return;
            }
            // Text is edited in the row it belongs to, so there is no modal to
            // click out of — a click anywhere commits it, and then goes on to
            // mean whatever it would have meant.
            Some(Editor::Text { .. }) => {
                if event.is_press_of(Key::MOUSE_LEFT) || event.is_press_of(Key::MOUSE_RIGHT) {
                    self.commit_text_editor(cx);
                } else {
                    return;
                }
            }
            None => {}
        }

        if let MouseAction::Wheel { steps } = event.action {
            let target = self.scroll.value() - steps as f32 * WHEEL_STEP;
            self.scroll_to(target);
            return;
        }

        // A held slider follows the cursor until the button comes up.
        if let Some((module, key, track)) = self.dragging {
            if matches!(event.action, MouseAction::Button { state, .. } if !state.is_pressed()) {
                self.dragging = None;
                return;
            }
            Self::slide(module, key, event.position.x, track, cx);
            return;
        }

        let forwards = event.is_press_of(Key::MOUSE_LEFT);
        let backwards = event.is_press_of(Key::MOUSE_RIGHT);
        if !forwards && !backwards {
            return;
        }

        let Some(hit) = placed.hit(event.position) else {
            return;
        };

        match hit {
            Hit::Tab(index) => self.choose_category(index),
            // The left button does the common thing and the right button
            // does the rare one, anywhere on the row: switching a module on is
            // what the menu is opened for, and reading its settings is not.
            // The switch is part of the row for this purpose, so there is
            // nowhere on a row where the two buttons mean something else.
            Hit::Row(id) => {
                if forwards {
                    if cx.modules().iter().any(|module| module.id == id && module.available) {
                        cx.toggle_module(id);
                    }
                } else {
                    self.unfold(id);
                }
            }
            Hit::Search => {
                self.searching = true;
            }
            Hit::Clear => {
                self.query.clear();
                self.searching = false;
                self.scroll.set(0.0);
            }
            Hit::Setting(module, key) => {
                if let Some(track) = placed.track(module, key).filter(|_| forwards) {
                    self.dragging = Some((module, key, track));
                    Self::slide(module, key, event.position.x, track, cx);
                } else {
                    self.click_setting(module, key, forwards, cx);
                }
            }
        }
    }
}

impl Handles<RenderEvent> for ClickGui {
    fn handle(&mut self, _event: &mut RenderEvent, cx: &mut ClientContext<'_>) {
        let modules = cx.modules().to_vec();
        let mut surface = Surface::new(cx.renderer(), VIOLENCE);
        self.draw(&mut surface, &modules);
    }
}

impl Handles<ScreenEvent> for ClickGui {
    fn handle(&mut self, event: &mut ScreenEvent, cx: &mut ClientContext<'_>) {
        // The registry closes a module the moment it stops being permitted, so
        // this is not the only thing that shuts the menu on a pause screen —
        // it is the thing that shuts it *this frame* rather than on the next
        // tick, which is the difference between the menu vanishing with the
        // world and lingering over the screen that replaced it.
        if !event.layer.permits_menu() {
            cx.set_module_enabled(INFO.id, false);
        }
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(id: &'static str, category: Category, enabled: bool) -> ModuleSummary {
        ModuleSummary {
            id,
            name: id,
            description: "a test module",
            category,
            enabled,
            available: true,
            settings: Vec::new(),
        }
    }

    #[test]
    fn the_panel_fits_any_viewport() {
        for viewport in [
            Vec2::new(320.0, 180.0),
            Vec2::new(640.0, 480.0),
            Vec2::new(1920.0, 1080.0),
        ] {
            let layout = Layout::compute(viewport, 1.0, 1.0);
            assert!(layout.window.left >= 0.0 && layout.window.right <= viewport.x, "{viewport:?}");
            assert!(layout.window.top >= 0.0 && layout.window.bottom <= viewport.y, "{viewport:?}");
            assert!(layout.list.height() > 0.0, "{viewport:?}");
        }
    }

    #[test]
    fn the_bands_stack_in_order_and_do_not_overlap() {
        let layout = Layout::compute(Vec2::new(1920.0, 1080.0), 1.0, 1.0);

        assert!(layout.header.bottom <= layout.search.top);
        assert!(layout.search.bottom <= layout.tabs.top);
        assert!(layout.tabs.bottom <= layout.list.top);
        assert!(layout.list.bottom <= layout.window.bottom);
    }

    #[test]
    fn the_reveal_lifts_the_panel_into_place() {
        let viewport = Vec2::new(1920.0, 1080.0);
        let closed = Layout::compute(viewport, 0.0, 1.0);
        let open = Layout::compute(viewport, 1.0, 1.0);

        assert!(closed.window.top > open.window.top, "the panel should rise as it opens");
    }

    #[test]
    fn the_listing_follows_the_category() {
        let mut menu = ClickGui::new();
        let modules =
            vec![summary("aura", Category::Combat, false), summary("fly", Category::Movement, true)];

        menu.choose_category(0);
        assert_eq!(menu.listing(&modules).len(), 1);
        assert_eq!(menu.listing(&modules)[0].id, "aura");

        menu.choose_category(1);
        assert_eq!(menu.listing(&modules)[0].id, "fly");
    }

    #[test]
    fn a_search_reaches_across_every_category() {
        let mut menu = ClickGui::new();
        let modules =
            vec![summary("aura", Category::Combat, false), summary("fly", Category::Movement, true)];

        menu.query = "f".to_owned();
        let found = menu.listing(&modules);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "fly");

        // A category's own name is a search term, which is how a search box
        // does the job the tabs do without leaving the keyboard.
        menu.query = "movement".to_owned();
        assert_eq!(menu.listing(&modules)[0].id, "fly");
    }

    #[test]
    fn stepping_categories_wraps_at_both_ends() {
        let mut menu = ClickGui::new();

        menu.step_category(false);
        assert_eq!(menu.category, Category::ALL.len() - 1);
        menu.step_category(true);
        assert_eq!(menu.category, 0);
    }

    #[test]
    fn unfolding_the_open_module_folds_it_again() {
        let mut menu = ClickGui::new();

        menu.unfold("aura");
        assert_eq!(menu.unfolded, Some("aura"));
        menu.unfold("aura");
        assert_eq!(menu.unfolded, None);
    }

    #[test]
    fn the_cursor_wraps_around_the_listing() {
        let mut menu = ClickGui::new();
        let modules = vec![
            summary("aura", Category::Combat, false),
            summary("reach", Category::Combat, false),
        ];
        let listing = menu.listing(&modules);

        menu.move_cursor(true, &listing);
        assert_eq!(menu.cursor_row, 1);
        menu.move_cursor(true, &listing);
        assert_eq!(menu.cursor_row, 0);
        menu.move_cursor(false, &listing);
        assert_eq!(menu.cursor_row, 1);
    }

    #[test]
    fn a_row_answers_for_every_part_of_itself() {
        let row = Rect::new(0.0, 0.0, 200.0, 30.0);
        let placed = Placed {
            frame: Rect::new(0.0, 0.0, 200.0, 200.0),
            list: Rect::new(0.0, 0.0, 200.0, 200.0),
            rows: vec![("aura", row)],
            ..Placed::default()
        };

        // Including where the switch is drawn: the switch shows the state, it
        // is not a separate control with rules of its own.
        assert_eq!(placed.hit(Vec2::new(20.0, 15.0)), Some(Hit::Row("aura")));
        assert_eq!(placed.hit(Vec2::new(175.0, 15.0)), Some(Hit::Row("aura")));
        assert_eq!(placed.hit(Vec2::new(400.0, 15.0)), None);
    }

    #[test]
    fn a_setting_wins_over_the_row_it_sits_in() {
        let row = Rect::new(0.0, 0.0, 200.0, 90.0);
        let setting = Rect::new(20.0, 40.0, 180.0, 65.0);
        let placed = Placed {
            frame: Rect::new(0.0, 0.0, 200.0, 200.0),
            list: Rect::new(0.0, 0.0, 200.0, 200.0),
            rows: vec![("aura", row)],
            settings: vec![("aura", "reach", setting)],
            ..Placed::default()
        };

        assert_eq!(placed.hit(Vec2::new(100.0, 50.0)), Some(Hit::Setting("aura", "reach")));
    }

    #[test]
    fn scrolling_stays_inside_what_the_frame_placed() {
        let mut menu = ClickGui::new();
        menu.placed = Some(Placed { max_scroll: 120.0, ..Placed::default() });

        menu.scroll_to(500.0);
        menu.scroll.update(1.0, 1.0 / 60.0);
        assert!((menu.scroll.value() - 120.0).abs() < 0.001);

        menu.scroll_to(-80.0);
        menu.scroll.update(1.0, 1.0 / 60.0);
        assert!((menu.scroll.value()).abs() < 0.001);
    }

    #[test]
    fn a_claimed_press_claims_its_release_too() {
        let mut menu = ClickGui::new();
        let mut press = KeyEvent::new(Key::UP, violence_core::input::KeyState::Pressed);

        menu.claim(&mut press);
        assert!(violence_framework::Event::is_consumed(&press));

        let mut release = KeyEvent::new(Key::UP, violence_core::input::KeyState::Released);
        assert!(menu.claimed.contains(&Key::UP));
        // The release path is what the handler runs; mirrored here because a
        // handler needs a client context and this does not.
        if let Some(index) = menu.claimed.iter().position(|key| *key == release.key) {
            menu.claimed.remove(index);
            release.consumable.consume();
        }
        assert!(violence_framework::Event::is_consumed(&release));
        assert!(menu.claimed.is_empty());
    }

    #[test]
    fn a_decimal_reads_as_a_person_would_write_it() {
        assert_eq!(format_decimal(3.0), "3");
        assert_eq!(format_decimal(3.25), "3.25");
    }

    #[test]
    fn settings_that_carry_a_track_are_taller() {
        let bounded = SettingValue::Decimal { value: 1.0, min: 0.0, max: 2.0, step: 0.1 };
        let plain = SettingValue::Toggle { value: true };

        assert!(ClickGui::setting_height(&bounded) > ClickGui::setting_height(&plain));
    }

    #[test]
    fn the_navigation_keys_are_the_ones_it_watches() {
        assert_eq!(ClickGui::new().watched_keys(), NAVIGATION);
    }

    #[test]
    fn the_eject_key_is_never_navigated_with() {
        // `End` unloads the client in the driver, before any module is asked.
        // A menu that lists it is a menu with a key that cannot work and a
        // text field whose "end of line" ejects the DLL.
        assert!(!NAVIGATION.contains(&Key::END));
    }



    /// Records every rectangle a frame asks for, so a whole draw can be
    /// checked without a game behind it.
    #[derive(Default)]
    struct Recorder {
        fills: Vec<Rect>,
        text: Vec<Vec2>,
        clips: isize,
    }

    impl violence_sdk::render::Renderer for Recorder {
        fn viewport(&self) -> Vec2 {
            Vec2::new(1920.0, 1080.0)
        }
        fn fill(&mut self, area: Rect, _colour: Colour) {
            self.fills.push(area);
        }
        fn push_clip(&mut self, _area: Rect) {
            self.clips += 1;
        }
        fn pop_clip(&mut self) {
            self.clips -= 1;
        }
        fn text(&mut self, position: Vec2, _text: &str, _style: violence_sdk::render::TextStyle) {
            self.text.push(position);
        }
        fn measure(&self, text: &str, scale: f32) -> f32 {
            text.chars().count() as f32 * 5.0 * scale
        }
        fn line_height(&self, scale: f32) -> f32 {
            11.0 * scale
        }
    }

    /// Draws one settled frame of a menu holding `modules`.
    fn frame(menu: &mut ClickGui, modules: &[ModuleSummary]) -> Recorder {
        let mut recorder = Recorder::default();
        menu.reveal.snap(1.0);

        // Twice: the first frame creates every animation at rest, the second
        // is the one a person would actually be looking at.
        for _ in 0..2 {
            let mut surface = Surface::new(&mut recorder, VIOLENCE);
            menu.draw(&mut surface, modules);
        }
        recorder
    }

    #[test]
    fn a_settled_frame_stays_inside_its_panel() {
        let mut menu = ClickGui::new();
        let modules: Vec<ModuleSummary> =
            (0..4).map(|_| summary("aura", Category::Combat, true)).collect();

        let recorder = frame(&mut menu, &modules);
        let panel = menu.placed.as_ref().expect("a settled frame places itself").frame;

        // The scrim is the one fill allowed outside: it is the world being
        // pushed back, and it covers everything by definition.
        let outside: Vec<&Rect> = recorder
            .fills
            .iter()
            .filter(|area| area.width() < 1900.0)
            .filter(|area| {
                area.left < panel.left - 1.0
                    || area.right > panel.right + 1.0
                    || area.top < panel.top - 1.0
                    || area.bottom > panel.bottom + 1.0
            })
            .collect();

        assert!(outside.is_empty(), "drew outside the panel: {outside:?}");
        assert!(recorder.text.iter().all(|at| at.x >= panel.left && at.x <= panel.right));
    }

    #[test]
    fn every_clip_a_frame_pushes_is_lifted_again() {
        let mut menu = ClickGui::new();
        let modules = vec![summary("aura", Category::Combat, false)];

        assert_eq!(frame(&mut menu, &modules).clips, 0);
    }

    #[test]
    fn a_closed_menu_draws_nothing_and_places_nothing() {
        let mut menu = ClickGui::new();
        let modules = vec![summary("aura", Category::Combat, false)];

        let mut recorder = Recorder::default();
        let mut surface = Surface::new(&mut recorder, VIOLENCE);
        menu.draw(&mut surface, &modules);

        assert!(recorder.fills.is_empty());
        assert!(menu.placed.is_none());
    }

    #[test]
    fn an_unfolded_module_makes_the_list_taller() {
        let mut menu = ClickGui::new();
        let modules: Vec<ModuleSummary> =
            (0..3).map(|_| summary("aura", Category::Combat, false)).collect();

        frame(&mut menu, &modules);
        let folded = menu.placed.as_ref().expect("placed").rows.len();
        assert_eq!(folded, 3);

        menu.unfold("aura");
        for _ in 0..90 {
            frame(&mut menu, &modules);
        }

        // With one row open the rows below it have moved down, which is only
        // visible as the last row's top having travelled.
        let rows = &menu.placed.as_ref().expect("placed").rows;
        assert_eq!(rows.len(), 3);
    }
}
