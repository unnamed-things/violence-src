//! Events, and the rule that makes them extensible.
//!
//! An event is any `'static` type that implements [`Event`]. Adding one takes
//! a struct and an `impl` — no registry to edit, no enum to extend, nothing
//! in this crate to touch. Modules opt into the events they care about, and a
//! module that has never heard of an event costs nothing when it fires.
//!
//! Events carry owned data only. Anything borrowed from the frame — the
//! renderer above all — lives on the
//! [`ClientContext`](crate::context::ClientContext) instead, which is what
//! keeps events `'static` and therefore routable by type.

use core::any::Any;

use violence_core::input::{Key, KeyState};
use violence_core::math::Vec2;
use violence_memory::Address;

/// Something a module can be told about.
///
/// The blanket bound is deliberate: any owned type is an event, so a module
/// crate can define its own and dispatch it through the same machinery as the
/// built-in ones.
pub trait Event: Any + Send {
    /// Whether a handler has claimed this event and dispatch should stop.
    ///
    /// Events that cannot be cancelled leave this alone.
    fn is_consumed(&self) -> bool {
        false
    }
}

/// The cancellation flag an interruptible event embeds.
///
/// Kept as a field rather than a trait method so that consuming an event is a
/// plain mutation with no risk of a handler forgetting to report it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Consumable {
    consumed: bool,
}

impl Consumable {
    pub const fn new() -> Self {
        Self { consumed: false }
    }

    /// Claims the event. Later handlers will not run, and the caller that
    /// raised it should suppress whatever the game would have done.
    pub fn consume(&mut self) {
        self.consumed = true;
    }

    pub const fn is_consumed(self) -> bool {
        self.consumed
    }
}

/// Where a handler sits in the order for one event.
///
/// Lower runs first. A module that wants to see an event before anything can
/// consume it takes [`Priority::FIRST`]; one that wants the last word, such as
/// a HUD drawn over everything else, takes [`Priority::LAST`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority(i32);

impl Priority {
    pub const FIRST: Self = Self(-1000);
    pub const EARLY: Self = Self(-100);
    pub const NORMAL: Self = Self(0);
    pub const LATE: Self = Self(100);
    pub const LAST: Self = Self(1000);

    pub const fn new(value: i32) -> Self {
        Self(value)
    }

    pub const fn get(self) -> i32 {
        self.0
    }
}

impl Default for Priority {
    fn default() -> Self {
        Self::NORMAL
    }
}

// --- built-in events -------------------------------------------------------

/// One game tick. The unit of anything that should happen at game speed
/// rather than frame speed.
#[derive(Debug, Clone, Copy)]
pub struct TickEvent {
    /// Seconds since the previous tick.
    pub delta: f32,
}

impl Event for TickEvent {}

/// One frame, during which drawing through the context is meaningful.
#[derive(Debug, Clone, Copy)]
pub struct RenderEvent {
    /// Fraction of a tick elapsed, for interpolating motion.
    pub partial_ticks: f32,
}

impl Event for RenderEvent {}

/// Which of the game's screen layers is being rendered.
///
/// A frame can visit several layers. The HUD is the stable surface for client
/// overlays; pause is significant because it must own the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenLayer {
    Play,
    Hud,
    Zoom,
    F3,
    /// A renderer overlay, not the F3 game screen.
    Debug,
    Toast,
    Pause,
    Other,
    /// The current build did not provide a verified layer name.
    Unknown,
}

/// The game has reached a screen layer during rendering.
#[derive(Debug, Clone, Copy)]
pub struct ScreenEvent {
    pub layer: ScreenLayer,
}

impl Event for ScreenEvent {}

impl ScreenLayer {
    /// Whether the client's own menu may be open on this layer.
    ///
    /// A blocklist rather than an allowlist, and the direction is the whole
    /// point. The layer is read by walking three pointers out of a
    /// `ScreenView`, and every one of those offsets is a per-build fact that
    /// can be wrong or missing. An allowlist fails closed: one bad offset and
    /// the menu can never be opened on any screen, with nothing on screen to
    /// say why. A blocklist fails open — an unreadable layer behaves exactly
    /// as the client did before it could read layers at all, and only a screen
    /// positively identified as one of these closes the menu.
    ///
    /// [`Self::Pause`] is here because the pause screen owns the cursor, and
    /// [`Self::Other`] because it means a screen that was read successfully
    /// and is not one the client knows — an inventory, a sign, a chat box —
    /// all of which want the keyboard for themselves.
    pub const fn permits_menu(self) -> bool {
        !matches!(self, Self::Pause | Self::Other)
    }
}

/// A key or mouse button changed state.
///
/// Consuming this hides the input from the game, which is how a module claims
/// a key the game also uses.
#[derive(Debug, Clone, Copy)]
pub struct KeyEvent {
    pub key: Key,
    pub state: KeyState,
    /// Whether this is an auto-repeat rather than a fresh press.
    pub repeat: bool,
    pub consumable: Consumable,
}

impl KeyEvent {
    pub const fn new(key: Key, state: KeyState) -> Self {
        Self { key, state, repeat: false, consumable: Consumable::new() }
    }

    /// Whether this is a first press, which is what a keybind reacts to.
    pub const fn is_fresh_press(&self) -> bool {
        self.state.is_pressed() && !self.repeat
    }
}

impl Event for KeyEvent {
    fn is_consumed(&self) -> bool {
        self.consumable.is_consumed()
    }
}

/// A printable Unicode character produced by the active Windows keyboard
/// layout.  This is deliberately separate from [`KeyEvent`]: a virtual key
/// says which physical key was pressed, while this says what that key means
/// in the current layout (for example `ф` rather than `a`).
#[derive(Debug, Clone, Copy)]
pub struct TextEvent {
    pub character: char,
    pub consumable: Consumable,
}

impl TextEvent {
    pub const fn new(character: char) -> Self {
        Self { character, consumable: Consumable::new() }
    }
}

impl Event for TextEvent {
    fn is_consumed(&self) -> bool {
        self.consumable.is_consumed()
    }
}

/// What the mouse did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// The cursor moved and nothing else happened.
    Moved,
    /// A button changed state. The button is named in the same alphabet keys
    /// are, so a keybind can sit on one without anything special.
    Button { button: Key, state: KeyState },
    /// The wheel turned, in notches; positive is away from the hand.
    Wheel { steps: i32 },
}

/// The mouse moved, was clicked, or was scrolled.
///
/// Consuming it hides the event from the game, which is how a menu takes a
/// click without the player also swinging at whatever is behind it.
#[derive(Debug, Clone, Copy)]
pub struct MouseEvent {
    /// Where the cursor is, in the units a module draws in.
    pub position: Vec2,
    pub action: MouseAction,
    pub consumable: Consumable,
}

impl MouseEvent {
    pub const fn new(position: Vec2, action: MouseAction) -> Self {
        Self { position, action, consumable: Consumable::new() }
    }

    /// Whether this is a fresh press of `button`.
    pub const fn is_press_of(&self, button: Key) -> bool {
        matches!(
            self.action,
            MouseAction::Button { button: pressed, state: KeyState::Pressed }
                if pressed.code() == button.code()
        )
    }
}

impl Event for MouseEvent {
    fn is_consumed(&self) -> bool {
        self.consumable.is_consumed()
    }
}

/// The player attacked an entity. Consuming it cancels the attack.
#[derive(Debug, Clone, Copy)]
pub struct AttackEvent {
    pub target: Address,
    pub consumable: Consumable,
}

impl AttackEvent {
    pub const fn new(target: Address) -> Self {
        Self { target, consumable: Consumable::new() }
    }
}

impl Event for AttackEvent {
    fn is_consumed(&self) -> bool {
        self.consumable.is_consumed()
    }
}

/// A world became available, with a local player in it.
#[derive(Debug, Clone, Copy)]
pub struct WorldJoinEvent;

impl Event for WorldJoinEvent {}

/// The world went away.
#[derive(Debug, Clone, Copy)]
pub struct WorldLeaveEvent;

impl Event for WorldLeaveEvent {}

/// A module was switched on or off, by any route.
#[derive(Debug, Clone, Copy)]
pub struct ModuleToggledEvent {
    pub module: &'static str,
    /// The module's display name.
    ///
    /// Carried rather than looked up, because every listener wants it and the
    /// registry is mid-dispatch: a listener cannot borrow the registry to ask.
    /// Without it each one invents its own name from the identifier, and the
    /// client ends up calling the same module `module_list` in one corner of
    /// the screen and `Module List` in another.
    pub name: &'static str,
    pub enabled: bool,
    /// Whether this change is worth putting on screen.
    pub announced: bool,
}

impl Event for ModuleToggledEvent {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_screen_still_permits_the_menu() {
        // The whole point of the blocklist. A build whose screen offsets are
        // missing reports `Unknown` forever, and a menu that could never be
        // opened on such a build would look like a client that does not work.
        assert!(ScreenLayer::Unknown.permits_menu());
        assert!(ScreenLayer::Play.permits_menu());
        assert!(ScreenLayer::Hud.permits_menu());
        assert!(ScreenLayer::F3.permits_menu());
        assert!(ScreenLayer::Zoom.permits_menu());
        assert!(ScreenLayer::Debug.permits_menu());
        assert!(ScreenLayer::Toast.permits_menu());
    }

    #[test]
    fn a_screen_that_owns_the_cursor_forbids_the_menu() {
        assert!(!ScreenLayer::Pause.permits_menu());
        // `Other` is a screen that was read successfully and is not one the
        // client knows: an inventory, a sign, a chat box. All of them want the
        // keyboard, and none of them is a place for the menu.
        assert!(!ScreenLayer::Other.permits_menu());
    }

    #[test]
    fn priorities_order_first_to_last() {
        let mut order = [Priority::LAST, Priority::NORMAL, Priority::FIRST, Priority::EARLY];
        order.sort();

        assert_eq!(order, [Priority::FIRST, Priority::EARLY, Priority::NORMAL, Priority::LAST]);
        assert_eq!(Priority::default(), Priority::NORMAL);
    }

    #[test]
    fn consuming_is_visible_through_the_event() {
        let mut event = KeyEvent::new(Key::F1, KeyState::Pressed);

        assert!(!event.is_consumed());
        event.consumable.consume();
        assert!(event.is_consumed());
    }

    #[test]
    fn events_without_cancellation_are_never_consumed() {
        assert!(!TickEvent { delta: 0.05 }.is_consumed());
        assert!(!WorldJoinEvent.is_consumed());
    }

    #[test]
    fn a_repeat_is_not_a_fresh_press() {
        let mut event = KeyEvent::new(Key::F1, KeyState::Pressed);
        assert!(event.is_fresh_press());

        event.repeat = true;
        assert!(!event.is_fresh_press());

        let release = KeyEvent::new(Key::F1, KeyState::Released);
        assert!(!release.is_fresh_press());
    }
}
