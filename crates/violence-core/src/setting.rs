//! Typed, self-describing module settings.
//!
//! A module owns a [`SettingGroup`] and keeps a [`Handle`] per setting as a
//! plain field. The handle carries the setting's kind in the type system, so
//! `group.get(self.reach)` is statically known to hand back an `f32` and no
//! module ever downcasts or unwraps a value.
//!
//! The group doubles as the description the settings UI renders and the shape
//! the config file is written from, which keeps all three in step by
//! construction.

use core::fmt;
use core::marker::PhantomData;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::colour::Colour;
use crate::input::{BindMode, Key};

mod sealed {
    pub trait Sealed {}
}

/// The kinds a setting can take, used as the type parameter of [`Handle`].
pub mod kind {
    /// A boolean switch.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Toggle;
    /// A bounded whole number.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Integer;
    /// A bounded real number with a snap step.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Decimal;
    /// One of a fixed list of named options.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Choice;
    /// An RGBA colour.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Colour;
    /// A key or mouse button, plus how holding it behaves.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Bind;
    /// Free-form text.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Text;
}

/// A key/button binding together with how it is interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Binding {
    pub key: Key,
    pub mode: BindMode,
}

impl Binding {
    pub const fn new(key: Key, mode: BindMode) -> Self {
        Self { key, mode }
    }

    /// A toggle binding, the default for module keybinds.
    pub const fn toggle(key: Key) -> Self {
        Self::new(key, BindMode::Toggle)
    }

    /// A hold-to-activate binding.
    pub const fn hold(key: Key) -> Self {
        Self::new(key, BindMode::Hold)
    }

    pub const fn is_bound(self) -> bool {
        self.key.is_bound()
    }
}

/// The live value behind a setting.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingValue {
    Toggle {
        value: bool,
    },
    Integer {
        value: i32,
        min: i32,
        max: i32,
    },
    Decimal {
        value: f32,
        min: f32,
        max: f32,
        step: f32,
    },
    Choice {
        selected: usize,
        options: &'static [&'static str],
    },
    Colour {
        value: Colour,
    },
    Bind {
        value: Binding,
    },
    Text {
        value: String,
    },
}

impl SettingValue {
    /// A short human-readable rendering, used by the settings UI and logs.
    pub fn display(&self) -> String {
        match self {
            Self::Toggle { value } => (if *value { "on" } else { "off" }).to_owned(),
            Self::Integer { value, .. } => value.to_string(),
            Self::Decimal { value, .. } => format!("{value:.2}"),
            Self::Choice { selected, options } => {
                options.get(*selected).copied().unwrap_or("?").to_owned()
            }
            Self::Colour { value } => value.to_string(),
            Self::Bind { value } => value.key.name(),
            Self::Text { value } => value.clone(),
        }
    }

    /// Where the value sits between its bounds, as `0.0 ..= 1.0`.
    ///
    /// Kinds without bounds report `None`, which is how a slider widget knows
    /// it is looking at something it cannot draw.
    pub fn fraction(&self) -> Option<f32> {
        match *self {
            Self::Integer { value, min, max } if max > min => {
                Some((value - min) as f32 / (max - min) as f32)
            }
            Self::Decimal { value, min, max, .. } if max > min => Some((value - min) / (max - min)),
            Self::Choice { selected, options } if options.len() > 1 => {
                Some(selected as f32 / (options.len() - 1) as f32)
            }
            _ => None,
        }
    }

    /// Fits an incoming value into the shape of `self`, keeping `self`'s
    /// bounds and options.
    ///
    /// A menu writes through a snapshot, which can be a frame old, so the
    /// incoming kind is matched against the current one and anything that
    /// does not fit is dropped (`None`) rather than panicked on: a slider
    /// writing into a choice is a stale frame, not a broken client.
    pub fn coerce(self, incoming: Self) -> Option<Self> {
        match (self, incoming) {
            (Self::Toggle { .. }, Self::Toggle { value }) => Some(Self::Toggle { value }),
            (
                Self::Integer { value: _, min, max },
                Self::Integer { value, .. },
            ) => Some(Self::Integer { value: value.clamp(min, max), min, max }),
            (
                Self::Decimal { value: _, min, max, step },
                Self::Decimal { value, .. },
            ) => {
                let snapped = if step > 0.0 {
                    min + ((value - min) / step).round() * step
                } else {
                    value
                };
                Some(Self::Decimal { value: snapped.clamp(min, max), min, max, step })
            }
            (
                Self::Choice { selected: _, options },
                Self::Choice { selected: incoming, .. },
            ) => Some(Self::Choice { selected: incoming.min(options.len().saturating_sub(1)), options }),
            (Self::Colour { .. }, Self::Colour { value }) => Some(Self::Colour { value }),
            (Self::Bind { .. }, Self::Bind { value }) => Some(Self::Bind { value }),
            (Self::Text { .. }, Self::Text { value }) => Some(Self::Text { value }),
            _ => None,
        }
    }
}

/// One setting as a menu sees it: plain data, detached from the group.
///
/// The menu is handed these while the registry is iterating itself, so
/// nothing here reaches back into the group it came from. Writing goes
/// through the command queue, addressed by `key`.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingSnapshot {
    /// The stable identifier written to the config file.
    pub key: &'static str,
    /// The name shown in the UI.
    pub label: &'static str,
    pub description: &'static str,
    pub value: SettingValue,
}

/// A setting that governs whether another setting is worth showing.
///
/// Kept declarative rather than a closure so a group stays `Debug`, cloneable
/// and free of borrow-checker friction when the UI walks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    /// Always shown.
    #[default]
    Always,
    /// Shown while the named toggle is on.
    IfEnabled(Handle<kind::Toggle>),
    /// Shown while the named toggle is off.
    IfDisabled(Handle<kind::Toggle>),
    /// Shown while the named choice sits on a particular option.
    IfChoice(Handle<kind::Choice>, usize),
}

/// One setting: its identity, its documentation and its value.
#[derive(Debug, Clone)]
pub struct Setting {
    key: &'static str,
    label: &'static str,
    description: &'static str,
    value: SettingValue,
    default: SettingValue,
    visibility: Visibility,
}

impl Setting {
    /// The stable identifier written to the config file. Never translate this.
    pub fn key(&self) -> &'static str {
        self.key
    }

    /// The name shown in the UI.
    pub fn label(&self) -> &'static str {
        self.label
    }

    pub fn description(&self) -> &'static str {
        self.description
    }

    pub fn value(&self) -> &SettingValue {
        &self.value
    }

    pub fn visibility(&self) -> Visibility {
        self.visibility
    }

    pub fn is_default(&self) -> bool {
        self.value == self.default
    }

    fn reset(&mut self) {
        self.value = self.default.clone();
    }
}

/// A typed reference to a setting inside the group that produced it.
///
/// Handles are `Copy` and cheap; modules keep them as fields. A handle is only
/// meaningful for the group it came from — mixing groups is a programming
/// error the group's own assertions will catch.
pub struct Handle<K> {
    slot: u16,
    kind: PhantomData<fn() -> K>,
}

impl<K> Handle<K> {
    const fn new(slot: u16) -> Self {
        Self { slot, kind: PhantomData }
    }

    fn index(self) -> usize {
        self.slot as usize
    }
}

impl<K> Clone for Handle<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K> Copy for Handle<K> {}

impl<K> PartialEq for Handle<K> {
    fn eq(&self, other: &Self) -> bool {
        self.slot == other.slot
    }
}

impl<K> Eq for Handle<K> {}

impl<K> fmt::Debug for Handle<K> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Handle({})", self.slot)
    }
}

/// Bridges a [`kind`] marker to the value type it reads and writes.
pub trait SettingKind: sealed::Sealed {
    /// The Rust type callers exchange with the group.
    type Value;

    #[doc(hidden)]
    fn read(value: &SettingValue) -> Option<Self::Value>;

    #[doc(hidden)]
    fn write(slot: &mut SettingValue, value: Self::Value);
}

impl sealed::Sealed for kind::Toggle {}
impl SettingKind for kind::Toggle {
    type Value = bool;

    fn read(value: &SettingValue) -> Option<bool> {
        match value {
            SettingValue::Toggle { value } => Some(*value),
            _ => None,
        }
    }

    fn write(slot: &mut SettingValue, new: bool) {
        if let SettingValue::Toggle { value } = slot {
            *value = new;
        }
    }
}

impl sealed::Sealed for kind::Integer {}
impl SettingKind for kind::Integer {
    type Value = i32;

    fn read(value: &SettingValue) -> Option<i32> {
        match value {
            SettingValue::Integer { value, .. } => Some(*value),
            _ => None,
        }
    }

    fn write(slot: &mut SettingValue, new: i32) {
        if let SettingValue::Integer { value, min, max } = slot {
            *value = new.clamp(*min, *max);
        }
    }
}

impl sealed::Sealed for kind::Decimal {}
impl SettingKind for kind::Decimal {
    type Value = f32;

    fn read(value: &SettingValue) -> Option<f32> {
        match value {
            SettingValue::Decimal { value, .. } => Some(*value),
            _ => None,
        }
    }

    fn write(slot: &mut SettingValue, new: f32) {
        if let SettingValue::Decimal { value, min, max, step } = slot {
            let snapped = if *step > 0.0 {
                *min + ((new - *min) / *step).round() * *step
            } else {
                new
            };
            *value = snapped.clamp(*min, *max);
        }
    }
}

impl sealed::Sealed for kind::Choice {}
impl SettingKind for kind::Choice {
    type Value = usize;

    fn read(value: &SettingValue) -> Option<usize> {
        match value {
            SettingValue::Choice { selected, .. } => Some(*selected),
            _ => None,
        }
    }

    fn write(slot: &mut SettingValue, new: usize) {
        if let SettingValue::Choice { selected, options } = slot {
            if new < options.len() {
                *selected = new;
            }
        }
    }
}

impl sealed::Sealed for kind::Colour {}
impl SettingKind for kind::Colour {
    type Value = Colour;

    fn read(value: &SettingValue) -> Option<Colour> {
        match value {
            SettingValue::Colour { value } => Some(*value),
            _ => None,
        }
    }

    fn write(slot: &mut SettingValue, new: Colour) {
        if let SettingValue::Colour { value } = slot {
            *value = new;
        }
    }
}

impl sealed::Sealed for kind::Bind {}
impl SettingKind for kind::Bind {
    type Value = Binding;

    fn read(value: &SettingValue) -> Option<Binding> {
        match value {
            SettingValue::Bind { value } => Some(*value),
            _ => None,
        }
    }

    fn write(slot: &mut SettingValue, new: Binding) {
        if let SettingValue::Bind { value } = slot {
            *value = new;
        }
    }
}

impl sealed::Sealed for kind::Text {}
impl SettingKind for kind::Text {
    type Value = String;

    fn read(value: &SettingValue) -> Option<String> {
        match value {
            SettingValue::Text { value } => Some(value.clone()),
            _ => None,
        }
    }

    fn write(slot: &mut SettingValue, new: String) {
        if let SettingValue::Text { value } = slot {
            *value = new;
        }
    }
}

/// An ordered collection of settings owned by one module.
#[derive(Debug, Clone, Default)]
pub struct SettingGroup {
    settings: Vec<Setting>,
}

impl SettingGroup {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.settings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.settings.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Setting> {
        self.settings.iter()
    }

    /// The settings the UI should currently show, in declaration order.
    pub fn visible(&self) -> impl Iterator<Item = &Setting> {
        self.settings.iter().filter(|setting| self.is_visible(setting.visibility))
    }

    pub fn find(&self, key: &str) -> Option<&Setting> {
        self.settings.iter().find(|setting| setting.key == key)
    }

    /// Whether a visibility rule is currently satisfied.
    pub fn is_visible(&self, visibility: Visibility) -> bool {
        match visibility {
            Visibility::Always => true,
            Visibility::IfEnabled(handle) => self.get(handle),
            Visibility::IfDisabled(handle) => !self.get(handle),
            Visibility::IfChoice(handle, option) => self.get(handle) == option,
        }
    }

    /// Reads a setting through its handle.
    ///
    /// # Panics
    /// If the handle did not come from this group.
    pub fn get<K: SettingKind>(&self, handle: Handle<K>) -> K::Value {
        let setting = self
            .settings
            .get(handle.index())
            .unwrap_or_else(|| panic!("{handle:?} does not belong to this group"));

        K::read(&setting.value)
            .unwrap_or_else(|| panic!("{:?} holds a value of another kind", setting.key))
    }

    /// Writes a setting through its handle, clamping to its bounds.
    ///
    /// # Panics
    /// If the handle did not come from this group.
    pub fn set<K: SettingKind>(&mut self, handle: Handle<K>, value: K::Value) {
        let setting = self
            .settings
            .get_mut(handle.index())
            .unwrap_or_else(|| panic!("{handle:?} does not belong to this group"));

        K::write(&mut setting.value, value);
    }

    /// Flips a toggle and reports its new state.
    pub fn toggle(&mut self, handle: Handle<kind::Toggle>) -> bool {
        let flipped = !self.get(handle);
        self.set(handle, flipped);
        flipped
    }

    /// The name of the option a choice currently sits on.
    pub fn choice_name(&self, handle: Handle<kind::Choice>) -> &'static str {
        match self.settings[handle.index()].value {
            SettingValue::Choice { selected, options } => options.get(selected).copied().unwrap_or("?"),
            _ => unreachable!("handle kind is checked by the type system"),
        }
    }

    /// Whether a choice sits on the option with the given name.
    pub fn choice_is(&self, handle: Handle<kind::Choice>, option: &str) -> bool {
        self.choice_name(handle) == option
    }

    /// Advances a choice by `step` options, wrapping around either end.
    pub fn cycle_choice(&mut self, handle: Handle<kind::Choice>, step: i32) {
        let SettingValue::Choice { selected, options } = self.settings[handle.index()].value else {
            unreachable!("handle kind is checked by the type system");
        };

        let count = options.len();
        if count == 0 {
            return;
        }

        let magnitude = step.unsigned_abs() as usize % count;
        let next = if step >= 0 {
            (selected + magnitude) % count
        } else {
            (selected + count - magnitude) % count
        };

        self.set(handle, next);
    }

    /// Restores every setting to the value it was declared with.
    pub fn reset(&mut self) {
        for setting in &mut self.settings {
            setting.reset();
        }
    }

    /// Attaches a visibility rule to the most recently added setting.
    ///
    /// Reads naturally at the call site:
    /// `group.add_decimal(..); group.only_when(Visibility::IfEnabled(toggle));`
    pub fn only_when(&mut self, visibility: Visibility) {
        if let Some(setting) = self.settings.last_mut() {
            setting.visibility = visibility;
        }
    }

    /// The settings a menu can see right now, resolved against this group's
    /// own values.
    ///
    /// A menu runs while the registry is iterating its modules, so it is
    /// handed plain data rather than the group itself. Visibility is resolved
    /// here — with the live values in hand — so the snapshot says what to
    /// draw without the drawer having to understand the rules.
    pub fn snapshot(&self) -> Vec<SettingSnapshot> {
        self.settings
            .iter()
            .filter(|setting| self.is_visible(setting.visibility))
            .map(|setting| SettingSnapshot {
                key: setting.key,
                label: setting.label,
                description: setting.description,
                value: setting.value.clone(),
            })
            .collect()
    }

    /// Writes a setting addressed by its key, as a menu does through the
    /// command queue.
    ///
    /// Returns whether the key belonged to this group; a mismatch is a stale
    /// snapshot rather than a programming error, because a menu acts on what
    /// it last saw, which can be a frame behind the group. The value is
    /// coerced per kind, clamped to bounds, and an unknown key or a kind
    /// mismatch is simply refused.
    pub fn assign(&mut self, key: &str, value: SettingValue) -> bool {
        let Some(setting) = self.settings.iter_mut().find(|s| s.key == key) else {
            return false;
        };
        // `coerce` takes the current value by value and gives back the fitted
        // replacement, so the stale borrow of `setting` ends before the write.
        let current = setting.value.clone();
        if let Some(next) = SettingValue::coerce(current, value) {
            setting.value = next;
        }
        true
    }

    pub fn add_toggle(
        &mut self,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        default: bool,
    ) -> Handle<kind::Toggle> {
        self.push(key, label, description, SettingValue::Toggle { value: default })
    }

    pub fn add_integer(
        &mut self,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        default: i32,
        range: core::ops::RangeInclusive<i32>,
    ) -> Handle<kind::Integer> {
        let (min, max) = (*range.start(), *range.end());
        let value = SettingValue::Integer { value: default.clamp(min, max), min, max };
        self.push(key, label, description, value)
    }

    pub fn add_decimal(
        &mut self,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        default: f32,
        range: core::ops::RangeInclusive<f32>,
        step: f32,
    ) -> Handle<kind::Decimal> {
        let (min, max) = (*range.start(), *range.end());
        let value = SettingValue::Decimal { value: default.clamp(min, max), min, max, step };
        self.push(key, label, description, value)
    }

    /// Adds a choice. `default` is clamped into range, so an out-of-bounds
    /// default cannot leave the setting pointing at nothing.
    pub fn add_choice(
        &mut self,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        options: &'static [&'static str],
        default: usize,
    ) -> Handle<kind::Choice> {
        assert!(!options.is_empty(), "choice setting {key:?} needs at least one option");

        let selected = default.min(options.len() - 1);
        self.push(key, label, description, SettingValue::Choice { selected, options })
    }

    pub fn add_colour(
        &mut self,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        default: Colour,
    ) -> Handle<kind::Colour> {
        self.push(key, label, description, SettingValue::Colour { value: default })
    }

    pub fn add_bind(
        &mut self,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        default: Binding,
    ) -> Handle<kind::Bind> {
        self.push(key, label, description, SettingValue::Bind { value: default })
    }

    pub fn add_text(
        &mut self,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        default: &str,
    ) -> Handle<kind::Text> {
        let value = SettingValue::Text { value: default.to_owned() };
        self.push(key, label, description, value)
    }

    fn push<K>(
        &mut self,
        key: &'static str,
        label: &'static str,
        description: &'static str,
        value: SettingValue,
    ) -> Handle<K> {
        assert!(
            self.find(key).is_none(),
            "duplicate setting key {key:?}; config entries would collide"
        );
        let slot = u16::try_from(self.settings.len()).expect("a group cannot hold 65536 settings");

        self.settings.push(Setting {
            key,
            label,
            description,
            default: value.clone(),
            value,
            visibility: Visibility::Always,
        });

        Handle::new(slot)
    }

    /// Captures every non-default setting as config-file data.
    ///
    /// Defaults are skipped so the config stays small and so changing a
    /// default in code takes effect for anyone who never touched the setting.
    pub fn to_snapshot(&self) -> Snapshot {
        self.settings
            .iter()
            .filter(|setting| !setting.is_default())
            .map(|setting| (setting.key.to_owned(), StoredValue::capture(&setting.value)))
            .collect()
    }

    /// Applies config-file data, ignoring keys this build no longer has.
    ///
    /// Unknown keys are reported rather than dropped silently, so a renamed
    /// setting shows up in the log instead of quietly reverting.
    pub fn apply_snapshot(&mut self, snapshot: &Snapshot) -> Vec<String> {
        let mut unknown = Vec::new();

        for (key, stored) in snapshot {
            match self.settings.iter_mut().find(|setting| setting.key == key) {
                Some(setting) => stored.restore(&mut setting.value),
                None => unknown.push(key.clone()),
            }
        }

        unknown
    }
}

impl<'a> IntoIterator for &'a SettingGroup {
    type Item = &'a Setting;
    type IntoIter = core::slice::Iter<'a, Setting>;

    fn into_iter(self) -> Self::IntoIter {
        self.settings.iter()
    }
}

/// A group's persisted state, keyed by [`Setting::key`].
pub type Snapshot = BTreeMap<String, StoredValue>;

/// A setting value in the shape the config file stores it.
///
/// Choices are stored by option name and colours by hex string, so reordering
/// a choice list or reformatting a colour does not silently change anyone's
/// saved configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StoredValue {
    Toggle(bool),
    Integer(i64),
    Decimal(f64),
    Bind(StoredBind),
    Text(String),
}

/// The stored form of a keybind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredBind {
    pub key: Key,
    #[serde(default)]
    pub mode: BindMode,
}

impl StoredValue {
    fn capture(value: &SettingValue) -> Self {
        match value {
            SettingValue::Toggle { value } => Self::Toggle(*value),
            SettingValue::Integer { value, .. } => Self::Integer(i64::from(*value)),
            SettingValue::Decimal { value, .. } => Self::Decimal(f64::from(*value)),
            SettingValue::Choice { selected, options } => {
                Self::Text(options.get(*selected).copied().unwrap_or_default().to_owned())
            }
            SettingValue::Colour { value } => Self::Text(value.to_string()),
            SettingValue::Bind { value } => {
                Self::Bind(StoredBind { key: value.key, mode: value.mode })
            }
            SettingValue::Text { value } => Self::Text(value.clone()),
        }
    }

    /// Writes this stored value into a live setting, keeping the setting's
    /// bounds. A value of the wrong shape leaves the setting untouched.
    fn restore(&self, slot: &mut SettingValue) {
        match (self, slot) {
            (Self::Toggle(stored), SettingValue::Toggle { value }) => *value = *stored,
            (Self::Integer(stored), SettingValue::Integer { value, min, max }) => {
                *value = (*stored as i32).clamp(*min, *max);
            }
            (Self::Decimal(stored), SettingValue::Decimal { value, min, max, .. }) => {
                *value = (*stored as f32).clamp(*min, *max);
            }
            // Whole numbers in TOML deserialise as integers even where the
            // setting is a decimal, so accept that pairing too.
            (Self::Integer(stored), SettingValue::Decimal { value, min, max, .. }) => {
                *value = (*stored as f32).clamp(*min, *max);
            }
            (Self::Text(stored), SettingValue::Choice { selected, options }) => {
                if let Some(index) = options.iter().position(|option| option == stored) {
                    *selected = index;
                }
            }
            (Self::Text(stored), SettingValue::Colour { value }) => {
                if let Ok(parsed) = stored.parse() {
                    *value = parsed;
                }
            }
            (Self::Text(stored), SettingValue::Text { value }) => value.clone_from(stored),
            (Self::Bind(stored), SettingValue::Bind { value }) => {
                *value = Binding::new(stored.key, stored.mode);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
// Clamping and step snapping are specified exactly, so exact comparison is
// the assertion being made rather than an accident of floating point.
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    const MODES: &[&str] = &["Smooth", "Instant", "Snap"];

    fn sample() -> (SettingGroup, Handle<kind::Toggle>, Handle<kind::Decimal>, Handle<kind::Choice>) {
        let mut group = SettingGroup::new();
        let enabled = group.add_toggle("enabled", "Enabled", "", true);
        let speed = group.add_decimal("speed", "Speed", "", 1.0, 0.0..=4.0, 0.5);
        group.only_when(Visibility::IfEnabled(enabled));
        let mode = group.add_choice("mode", "Mode", "", MODES, 0);

        (group, enabled, speed, mode)
    }

    #[test]
    fn handles_read_and_write_their_own_kind() {
        let (mut group, enabled, speed, mode) = sample();

        assert!(group.get(enabled));
        group.set(speed, 2.5);
        assert_eq!(group.get(speed), 2.5);
        group.set(mode, 2);
        assert_eq!(group.choice_name(mode), "Snap");
    }

    #[test]
    fn numeric_writes_clamp_and_snap() {
        let (mut group, _, speed, _) = sample();

        group.set(speed, 99.0);
        assert_eq!(group.get(speed), 4.0);
        group.set(speed, -5.0);
        assert_eq!(group.get(speed), 0.0);
        group.set(speed, 1.2);
        assert_eq!(group.get(speed), 1.0, "should snap to the 0.5 step");
    }

    #[test]
    fn choice_cycles_in_both_directions() {
        let (mut group, _, _, mode) = sample();

        group.cycle_choice(mode, -1);
        assert_eq!(group.choice_name(mode), "Snap");
        group.cycle_choice(mode, 1);
        assert_eq!(group.choice_name(mode), "Smooth");
    }

    #[test]
    fn visibility_follows_its_governing_toggle() {
        let (mut group, enabled, _, _) = sample();

        assert_eq!(group.visible().count(), 3);
        group.set(enabled, false);
        assert_eq!(group.visible().count(), 2, "speed should hide with its toggle");
    }

    #[test]
    fn snapshot_holds_only_changed_settings() {
        let (mut group, _, speed, _) = sample();
        assert!(group.to_snapshot().is_empty());

        group.set(speed, 3.0);
        let snapshot = group.to_snapshot();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot["speed"], StoredValue::Decimal(3.0));
    }

    #[test]
    fn snapshot_round_trips_through_a_fresh_group() {
        let (mut group, enabled, speed, mode) = sample();
        group.set(enabled, false);
        group.set(speed, 3.5);
        group.set(mode, 1);
        let snapshot = group.to_snapshot();

        let (mut restored, ..) = sample();
        assert!(restored.apply_snapshot(&snapshot).is_empty());

        assert!(!restored.get(enabled));
        assert_eq!(restored.get(speed), 3.5);
        assert_eq!(restored.choice_name(mode), "Instant");
    }

    #[test]
    fn choices_are_stored_by_name_so_reordering_is_safe() {
        let (mut group, _, _, mode) = sample();
        group.set(mode, 2);

        assert_eq!(group.to_snapshot()["mode"], StoredValue::Text("Snap".to_owned()));
    }

    #[test]
    fn unknown_snapshot_keys_are_reported() {
        let (mut group, ..) = sample();
        let mut snapshot = Snapshot::new();
        snapshot.insert("removed_setting".to_owned(), StoredValue::Toggle(true));

        assert_eq!(group.apply_snapshot(&snapshot), vec!["removed_setting".to_owned()]);
    }

    #[test]
    fn restored_values_are_still_clamped() {
        let (mut group, _, speed, _) = sample();
        let mut snapshot = Snapshot::new();
        snapshot.insert("speed".to_owned(), StoredValue::Decimal(1000.0));

        group.apply_snapshot(&snapshot);
        assert_eq!(group.get(speed), 4.0);
    }

    #[test]
    fn reset_restores_declared_defaults() {
        let (mut group, enabled, speed, _) = sample();
        group.set(enabled, false);
        group.set(speed, 4.0);

        group.reset();
        assert!(group.get(enabled));
        assert_eq!(group.get(speed), 1.0);
    }

    #[test]
    #[should_panic(expected = "duplicate setting key")]
    fn duplicate_keys_are_rejected() {
        let mut group = SettingGroup::new();
        group.add_toggle("same", "A", "", false);
        group.add_toggle("same", "B", "", false);
    }
}
