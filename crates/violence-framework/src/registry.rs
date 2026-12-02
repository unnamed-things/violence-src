//! The collection of modules, and everything done to them as a group.
//!
//! The registry owns every module, decides which of them this build of the
//! game can support, routes events to them, applies keybinds, and moves their
//! state to and from the config file. A module never does any of that for
//! itself, which is what keeps modules short.

use std::collections::HashMap;
use std::sync::Arc;

use violence_core::config::{Config, ModuleState};
use violence_core::input::{BindMode, Key, KeyState};
use violence_core::setting::{kind, Handle, SettingGroup, SettingSnapshot};
use violence_sdk::render::Renderer;
use violence_sdk::GameContext;
use violence_symbols::SymbolTable;

use crate::context::{ClientContext, Command, CommandQueue};
use crate::dispatch::{Activity, Dispatcher, Subscriptions};
use crate::event::{Event, KeyEvent, ModuleToggledEvent};
use crate::module::{install_keybind, Availability, Category, Module, ModuleInfo};

/// How many rounds of queued commands to apply before giving up.
///
/// A module that toggles another module which toggles it back would otherwise
/// spin forever; this bounds it and lets the caller see the leftovers.
const MAX_COMMAND_ROUNDS: usize = 8;

/// A stable reference to a registered module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleHandle(usize);

impl ModuleHandle {
    fn index(self) -> usize {
        self.0
    }
}

struct Slot {
    module: Box<dyn Module>,
    enabled: bool,
    availability: Availability,
    keybind: Handle<kind::Bind>,
}

impl Slot {
    /// Whether events routed `WhenEnabled` should reach this module.
    fn is_active(&self) -> bool {
        self.enabled && self.availability.is_available()
    }
}

/// What one module looks like from outside, for an interface that draws them.
///
/// Deliberately plain data with no handle in it. A menu is handed a slice of
/// these while the registry is busy iterating itself, so anything that could
/// be used to reach back into the registry would be a borrow waiting to fail.
/// Acting on a module goes through the command queue instead.
#[derive(Debug, Clone, PartialEq)]
pub struct ModuleSummary {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub category: Category,
    pub enabled: bool,
    /// Whether this build has what the module needs. A menu greys these out
    /// rather than hiding them, because "cannot run here" is worth knowing.
    pub available: bool,
    /// The module's settings as the menu sees them, visibility resolved.
    ///
    /// Rebuilt with the directory whenever anything changes, so a menu is
    /// never drawing rules against values a frame old.
    pub settings: Vec<SettingSnapshot>,
}

/// Every module the client has, and the machinery around them.
#[derive(Default)]
pub struct ModuleRegistry {
    slots: Vec<Slot>,
    dispatcher: Dispatcher,
    by_id: HashMap<&'static str, usize>,
    /// How many times the state a config file remembers has changed.
    ///
    /// Bumped by a module switching on or off and by a setting being written,
    /// and by nothing else. It exists so that a client can tell whether what
    /// is on disk has fallen behind without serialising everything to find
    /// out — which is what makes saving on every change affordable.
    revision: u64,
    /// Rebuilt whenever the set or its state changes, never per frame.
    ///
    /// Shared rather than borrowed so that handing it to a context does not
    /// borrow the registry, which is mid-iteration at exactly that moment.
    directory: Arc<[ModuleSummary]>,
}

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    // -- registration ------------------------------------------------------

    /// Adds a module and records the events it subscribes to.
    ///
    /// # Panics
    /// If two modules share an identifier, which would make the config file
    /// ambiguous.
    pub fn register<M: Module>(&mut self, mut module: M) -> ModuleHandle {
        let info = *module.info();
        assert!(
            !self.by_id.contains_key(info.id),
            "two modules claim the identifier {:?}",
            info.id
        );

        let index = self.slots.len();
        let keybind = install_keybind(module.settings_mut(), &info);
        M::subscribe(&mut Subscriptions::new(&mut self.dispatcher, index));

        self.slots.push(Slot {
            module: Box::new(module),
            enabled: false,
            availability: Availability::Available,
            keybind,
        });
        self.by_id.insert(info.id, index);
        self.refresh_directory();

        ModuleHandle(index)
    }

    /// Works out which modules this build can support.
    ///
    /// Call once, after the symbol table is resolved and before any module is
    /// enabled. Modules that cannot run are switched off and stay off, and
    /// their reason is available through [`ModuleRegistry::availability`].
    /// Rebuilds the snapshot a menu draws from.
    ///
    /// Called from the three places that can change what it says, rather than
    /// once a frame: the set of modules, their availability, and whether each
    /// is switched on.
    fn refresh_directory(&mut self) {
        self.directory = self
            .slots
            .iter()
            .map(|slot| {
                let info = slot.module.info();
                ModuleSummary {
                    id: info.id,
                    name: info.name,
                    description: info.description,
                    category: info.category,
                    enabled: slot.enabled,
                    available: slot.availability.is_available(),
                    settings: slot.module.settings().snapshot(),
                }
            })
            .collect();
    }

    /// The snapshot a menu draws from.
    pub fn directory(&self) -> &[ModuleSummary] {
        &self.directory
    }

    /// A shared copy of that snapshot, for a caller that needs one while it
    /// also holds the registry mutably — which is every caller that builds a
    /// [`ClientContext`] around it.
    pub fn snapshot(&self) -> Arc<[ModuleSummary]> {
        Arc::clone(&self.directory)
    }

    /// Keys the switched-on modules have asked to be told about.
    ///
    /// Empty unless something that is running wants them, so the client is not
    /// sampling the keyboard on behalf of a menu nobody has opened.
    pub fn watched_keys(&self) -> Vec<Key> {
        let mut keys: Vec<Key> = self
            .slots
            .iter()
            .filter(|slot| slot.is_active())
            .flat_map(|slot| slot.module.watched_keys())
            .copied()
            .filter(|key| key.is_bound())
            .collect();

        keys.sort_unstable();
        keys.dedup();
        keys
    }

    pub fn evaluate_availability(&mut self, symbols: &SymbolTable) {
        for slot in &mut self.slots {
            slot.availability = Availability::evaluate(slot.module.as_ref(), symbols);
            if !slot.availability.is_available() {
                slot.enabled = false;
            }
        }

        self.refresh_directory();
    }

    // -- inspection --------------------------------------------------------

    /// How many times the state a config file remembers has changed.
    ///
    /// Only ever compared with a previously read value; the number itself
    /// means nothing, and it is free to wrap.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn find(&self, id: &str) -> Option<ModuleHandle> {
        self.by_id.get(id).copied().map(ModuleHandle)
    }

    pub fn info(&self, handle: ModuleHandle) -> &ModuleInfo {
        self.slots[handle.index()].module.info()
    }

    pub fn settings(&self, handle: ModuleHandle) -> &SettingGroup {
        self.slots[handle.index()].module.settings()
    }

    pub fn settings_mut(&mut self, handle: ModuleHandle) -> &mut SettingGroup {
        self.slots[handle.index()].module.settings_mut()
    }

    pub fn is_enabled(&self, handle: ModuleHandle) -> bool {
        self.slots[handle.index()].enabled
    }

    pub fn availability(&self, handle: ModuleHandle) -> &Availability {
        &self.slots[handle.index()].availability
    }

    pub fn status(&self, handle: ModuleHandle) -> Option<String> {
        self.slots[handle.index()].module.status()
    }

    /// Every module, in registration order.
    pub fn handles(&self) -> impl Iterator<Item = ModuleHandle> {
        (0..self.slots.len()).map(ModuleHandle)
    }

    /// Modules in one category, in registration order.
    pub fn in_category(&self, category: Category) -> impl Iterator<Item = ModuleHandle> + '_ {
        self.handles().filter(move |handle| self.info(*handle).category == category)
    }

    /// Modules that are switched on, for the on-screen list.
    pub fn active(&self) -> impl Iterator<Item = ModuleHandle> + '_ {
        self.handles().filter(move |handle| self.slots[handle.index()].is_active())
    }

    // -- state -------------------------------------------------------------

    /// Switches a module on or off, running its lifecycle hooks.
    ///
    /// Returns whether the state actually changed. Enabling a module that
    /// cannot run on this build does nothing and reports `false`.
    pub fn set_enabled(
        &mut self,
        handle: ModuleHandle,
        enabled: bool,
        cx: &mut ClientContext<'_>,
    ) -> bool {
        let slot = &mut self.slots[handle.index()];

        if slot.enabled == enabled || (enabled && !slot.availability.is_available()) {
            return false;
        }

        // Switching *off* is always allowed. Only switching on has to ask
        // whether the moment is right, or a module could get stuck on when the
        // thing that forbids it appears.
        if enabled && !slot.module.is_permitted(cx.game()) {
            return false;
        }

        slot.enabled = enabled;
        self.revision = self.revision.wrapping_add(1);
        if enabled {
            slot.module.on_enable(cx);
        } else {
            slot.module.on_disable(cx);
        }
        let &ModuleInfo { id, name, announced, .. } = slot.module.info();

        // The slot borrow ends here, so the registry may be taken whole. The
        // snapshot is refreshed before the event goes out, so a menu handling
        // it sees the state that caused it rather than the one before.
        self.refresh_directory();

        let mut event = ModuleToggledEvent { module: id, name, enabled, announced };
        self.dispatch(&mut event, cx);

        true
    }

    pub fn toggle(&mut self, handle: ModuleHandle, cx: &mut ClientContext<'_>) -> bool {
        let enabled = !self.slots[handle.index()].enabled;
        self.set_enabled(handle, enabled, cx)
    }

    /// Switches everything off, which is what shutdown does.
    pub fn disable_all(&mut self, cx: &mut ClientContext<'_>) {
        for index in 0..self.slots.len() {
            self.set_enabled(ModuleHandle(index), false, cx);
        }
    }

    // -- dispatch ----------------------------------------------------------

    /// Sends an event to the modules that subscribed to it.
    ///
    /// Prefer [`ModuleRegistry::fire`], which also applies whatever the
    /// handlers asked for.
    pub fn dispatch<E: Event>(&mut self, event: &mut E, cx: &mut ClientContext<'_>) {
        // Split the borrow: the dispatcher is read while the modules it names
        // are written, and they are different fields.
        let Self { slots, dispatcher, .. } = self;

        dispatcher.each_route::<E>(|index, activity, invoke| {
            if event.is_consumed() {
                return false;
            }

            let slot = &mut slots[index];
            if activity == Activity::WhenEnabled && !slot.is_active() {
                return true;
            }

            invoke(slot.module.as_mut(), event, cx);
            true
        });
    }

    /// Dispatches an event and carries out what the handlers asked for.
    ///
    /// Returns the commands the registry does not own — chat messages and
    /// config saves — for the client to deal with.
    pub fn fire<E: Event>(
        &mut self,
        event: &mut E,
        game: &GameContext,
        renderer: &mut dyn Renderer,
    ) -> Vec<Command> {
        let mut queue = CommandQueue::new();
        // Cloned out first: the context borrows it while `dispatch` takes the
        // registry whole, and the two cannot both be borrows of `self`.
        let directory = Arc::clone(&self.directory);

        {
            let mut cx = ClientContext::new(game, renderer, &mut queue, &directory);
            self.dispatch(event, &mut cx);
        }

        let mut outstanding = Vec::new();

        for _ in 0..MAX_COMMAND_ROUNDS {
            let pending = queue.drain();
            if pending.is_empty() {
                break;
            }

            let mut follow_up = CommandQueue::new();
            {
                let mut cx = ClientContext::new(game, renderer, &mut follow_up, &directory);
                for command in pending {
                    if let Some(unhandled) = self.apply(command, &mut cx) {
                        outstanding.push(unhandled);
                    }
                }
            }
            queue = follow_up;
        }

        outstanding
    }

    /// Carries out one command, returning it if it is not the registry's to
    /// carry out.
    fn apply(&mut self, command: Command, cx: &mut ClientContext<'_>) -> Option<Command> {
        match command {
            Command::SetEnabled { ref module, enabled } => {
                if let Some(handle) = self.find(module) {
                    self.set_enabled(handle, enabled, cx);
                }
                None
            }
            Command::Toggle { ref module } => {
                if let Some(handle) = self.find(module) {
                    self.toggle(handle, cx);
                }
                None
            }
            Command::SetSetting { ref module, ref key, ref value } => {
                if let Some(handle) = self.find(module) {
                    self.slots[handle.index()]
                        .module
                        .settings_mut()
                        .assign(key, value.clone());
                    self.revision = self.revision.wrapping_add(1);
                    // The directory carries the settings the menu draws from,
                    // so a write that skips the rebuild would be a write the
                    // menu never sees.
                    self.refresh_directory();
                }
                None
            }
            other => Some(other),
        }
    }

    // -- keybinds ----------------------------------------------------------

    /// Applies a key transition to every module bound to it.
    ///
    /// Toggle binds react to a fresh press; hold binds follow the key. The
    /// event is not consumed, because a client should not silently swallow
    /// keys the game also wants.
    pub fn handle_key(
        &mut self,
        event: &KeyEvent,
        game: &GameContext,
        renderer: &mut dyn Renderer,
    ) -> Vec<Command> {
        if !event.key.is_bound() {
            return Vec::new();
        }

        let mut wanted: Vec<(ModuleHandle, bool)> = Vec::new();

        for (index, slot) in self.slots.iter().enumerate() {
            let binding = slot.module.settings().get(slot.keybind);
            if binding.key != event.key {
                continue;
            }

            match binding.mode {
                BindMode::Toggle if event.is_fresh_press() => {
                    wanted.push((ModuleHandle(index), !slot.enabled));
                }
                BindMode::Hold => {
                    wanted.push((ModuleHandle(index), event.state == KeyState::Pressed));
                }
                BindMode::Toggle => {}
            }
        }

        let mut queue = CommandQueue::new();
        let directory = Arc::clone(&self.directory);
        {
            let mut cx = ClientContext::new(game, renderer, &mut queue, &directory);
            for (handle, enabled) in wanted {
                // Said out loud, because this is the one refusal a person is
                // looking at when it happens: they pressed the key, and
                // nothing appeared. Silence here reads as a broken client.
                if enabled && !self.slots[handle.index()].module.is_permitted(game) {
                    let name = self.slots[handle.index()].module.info().name;
                    cx.chat(format!("§7{name} cannot be used here."));
                    continue;
                }

                self.set_enabled(handle, enabled, &mut cx);
            }
        }

        queue.drain()
    }

    /// Switches off anything that is no longer allowed to be running.
    ///
    /// Called every tick, because what a module is permitted to do changes
    /// with the game rather than with the client: a menu opened in a world is
    /// still open when the player leaves it, and nothing else would notice.
    ///
    /// Returns the commands the registry does not own, as [`Self::fire`] does.
    pub fn enforce_permissions(
        &mut self,
        game: &GameContext,
        renderer: &mut dyn Renderer,
    ) -> Vec<Command> {
        let forbidden: Vec<ModuleHandle> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.enabled && !slot.module.is_permitted(game))
            .map(|(index, _)| ModuleHandle(index))
            .collect();

        if forbidden.is_empty() {
            return Vec::new();
        }

        let mut queue = CommandQueue::new();
        let directory = Arc::clone(&self.directory);
        {
            let mut cx = ClientContext::new(game, renderer, &mut queue, &directory);
            for handle in forbidden {
                self.set_enabled(handle, false, &mut cx);
            }
        }

        queue.drain()
    }

    /// The keys any module is bound to, for a menu that wants to show them.
    pub fn bound_keys(&self) -> Vec<(ModuleHandle, Key)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                let binding = slot.module.settings().get(slot.keybind);
                binding.is_bound().then_some((ModuleHandle(index), binding.key))
            })
            .collect()
    }

    // -- persistence -------------------------------------------------------

    /// Captures every module's state for the config file.
    pub fn capture_config(&self) -> Config {
        let mut config = Config::default();

        for slot in &self.slots {
            let info = slot.module.info();
            config.set_module(
                info.id,
                ModuleState {
                    enabled: slot.enabled,
                    settings: slot.module.settings().to_snapshot(),
                },
            );
        }

        config
    }

    /// Restores state from the config file.
    ///
    /// Settings are applied to every module; enabling is skipped for modules
    /// this build cannot support, so a config saved on a supported version
    /// does not try to switch things on here. Returns the config keys that no
    /// longer correspond to anything, for the caller to log.
    pub fn apply_config(&mut self, config: &Config, cx: &mut ClientContext<'_>) -> Vec<String> {
        let mut unknown = Vec::new();
        let mut to_enable = Vec::new();

        for (index, slot) in self.slots.iter_mut().enumerate() {
            let Some(state) = config.module(slot.module.info().id) else {
                // Nobody has expressed a preference about this one, so the
                // module's own default stands. This is the path a fresh
                // install takes for every module it has.
                if slot.module.info().starts_enabled && slot.availability.is_available() {
                    to_enable.push(ModuleHandle(index));
                }
                continue;
            };

            for key in slot.module.settings_mut().apply_snapshot(&state.settings) {
                unknown.push(format!("{}.{key}", slot.module.info().id));
            }

            if state.enabled && slot.availability.is_available() {
                to_enable.push(ModuleHandle(index));
            }
        }

        for identifier in config.modules.keys() {
            if !self.by_id.contains_key(identifier.as_str()) {
                unknown.push(identifier.clone());
            }
        }

        for handle in to_enable {
            self.set_enabled(handle, true, cx);
        }

        unknown
    }
}

impl core::fmt::Debug for ModuleRegistry {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ModuleRegistry")
            .field("modules", &self.slots.len())
            .field("enabled", &self.slots.iter().filter(|slot| slot.enabled).count())
            .field("dispatcher", &self.dispatcher)
            // `slots` holds trait objects with no useful Debug of their own.
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use violence_core::setting::{Binding, Snapshot};
    use violence_core::version::{Version, VersionRequirement};
    use violence_memory::Image;
    use violence_sdk::render::NullRenderer;
    use violence_symbols::catalogue::func;
    use violence_symbols::SymbolId;

    use super::*;
    use crate::dispatch::Handles;
    use crate::event::{Priority, TickEvent};

    const GAME: Version = Version::release(1, 21, 50);

    /// Counts the ticks it is given, and records the order handlers ran in.
    struct Counter {
        settings: SettingGroup,
        info: &'static ModuleInfo,
        ticks: u32,
        compatibility: VersionRequirement,
        required: &'static [SymbolId],
        enables: u32,
        disables: u32,
        /// Whether the moment allows it to run, which a test controls directly.
        permitted: bool,
    }

    macro_rules! module_info {
        ($constant:ident, $id:literal) => {
            const $constant: ModuleInfo =
                ModuleInfo::new($id, $id, "a test module", Category::Utility);
        };
    }

    module_info!(FIRST, "first");
    module_info!(SECOND, "second");
    module_info!(GATED, "gated");

    /// Switched on for anyone who has not said otherwise.
    const SHOWN: ModuleInfo =
        ModuleInfo::new("shown", "shown", "a test module", Category::Interface)
            .enabled_by_default();

    impl Counter {
        fn new(info: &'static ModuleInfo) -> Self {
            Self {
                settings: SettingGroup::new(),
                info,
                ticks: 0,
                compatibility: VersionRequirement::any(),
                required: &[],
                enables: 0,
                disables: 0,
                permitted: true,
            }
        }

        fn needing(mut self, required: &'static [SymbolId]) -> Self {
            self.required = required;
            self
        }

        fn supporting(mut self, compatibility: VersionRequirement) -> Self {
            self.compatibility = compatibility;
            self
        }
    }

    impl Module for Counter {
        fn info(&self) -> &ModuleInfo {
            self.info
        }

        fn settings(&self) -> &SettingGroup {
            &self.settings
        }

        fn settings_mut(&mut self) -> &mut SettingGroup {
            &mut self.settings
        }

        fn compatibility(&self) -> VersionRequirement {
            self.compatibility.clone()
        }

        fn required_symbols(&self) -> &'static [SymbolId] {
            self.required
        }

        fn is_permitted(&self, _game: &GameContext) -> bool {
            self.permitted
        }

        fn on_enable(&mut self, _cx: &mut ClientContext<'_>) {
            self.enables += 1;
        }

        fn on_disable(&mut self, _cx: &mut ClientContext<'_>) {
            self.disables += 1;
        }

        fn subscribe(subscriptions: &mut Subscriptions<'_, Self>) {
            subscriptions.on_at::<TickEvent>(Priority::NORMAL);
        }
    }

    impl Handles<TickEvent> for Counter {
        fn handle(&mut self, _event: &mut TickEvent, _cx: &mut ClientContext<'_>) {
            self.ticks += 1;
        }
    }

    /// Watches every tick whether it is switched on or not.
    struct Observer {
        settings: SettingGroup,
        ticks: u32,
    }

    const OBSERVER: ModuleInfo =
        ModuleInfo::new("observer", "Observer", "always listening", Category::Client);

    impl Module for Observer {
        fn info(&self) -> &ModuleInfo {
            &OBSERVER
        }

        fn settings(&self) -> &SettingGroup {
            &self.settings
        }

        fn settings_mut(&mut self) -> &mut SettingGroup {
            &mut self.settings
        }

        fn subscribe(subscriptions: &mut Subscriptions<'_, Self>) {
            subscriptions.always::<TickEvent>();
        }
    }

    impl Handles<TickEvent> for Observer {
        fn handle(&mut self, _event: &mut TickEvent, cx: &mut ClientContext<'_>) {
            self.ticks += 1;
            if self.ticks == 1 {
                // Proves a handler can act on another module without
                // reaching into the registry it is being iterated by.
                cx.set_module_enabled("first", true);
            }
        }
    }

    fn game(symbols: SymbolTable) -> GameContext {
        let image = Image::main().expect("the test executable is a loaded PE");
        GameContext::new(image, symbols)
    }

    fn ticks_of(registry: &ModuleRegistry, id: &str) -> u32 {
        let handle = registry.find(id).expect("module is registered");
        registry.slots[handle.index()]
            .module
            .as_any()
            .downcast_ref::<Counter>()
            .expect("that module is a Counter")
            .ticks
    }

    #[test]
    fn only_enabled_modules_receive_events() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();
        let mut registry = ModuleRegistry::new();

        let first = registry.register(Counter::new(&FIRST));
        registry.register(Counter::new(&SECOND));
        registry.evaluate_availability(game.symbols());

        let mut queue = CommandQueue::new();
        {
            let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
            registry.set_enabled(first, true, &mut cx);
        }

        registry.fire(&mut TickEvent { delta: 0.05 }, &game, &mut renderer);

        assert_eq!(ticks_of(&registry, "first"), 1);
        assert_eq!(ticks_of(&registry, "second"), 0);
    }

    #[test]
    fn an_always_route_fires_while_switched_off() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();
        let mut registry = ModuleRegistry::new();

        registry.register(Observer { settings: SettingGroup::new(), ticks: 0 });
        let first = registry.register(Counter::new(&FIRST));
        registry.evaluate_availability(game.symbols());

        assert!(!registry.is_enabled(first));
        registry.fire(&mut TickEvent { delta: 0.05 }, &game, &mut renderer);

        // The observer ran despite being off, and its queued request was
        // applied after dispatch finished.
        assert!(registry.is_enabled(first), "the observer's request should have been applied");
    }

    #[test]
    fn a_module_missing_a_symbol_cannot_be_enabled() {
        const NEEDS_ATTACK: &[SymbolId] = &[func::GAME_MODE_TICK.id()];

        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();
        let mut registry = ModuleRegistry::new();

        let gated = registry.register(Counter::new(&GATED).needing(NEEDS_ATTACK));
        registry.evaluate_availability(game.symbols());

        assert!(!registry.availability(gated).is_available());

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
        assert!(!registry.set_enabled(gated, true, &mut cx));
        assert!(!registry.is_enabled(gated));
    }

    #[test]
    fn a_module_that_does_not_support_the_build_is_held_back() {
        let game = game(SymbolTable::empty(GAME));
        let mut registry = ModuleRegistry::new();

        let gated = registry.register(
            Counter::new(&GATED)
                .supporting(VersionRequirement::at_least(Version::release(1, 21, 90))),
        );
        registry.evaluate_availability(game.symbols());

        assert!(matches!(
            registry.availability(gated),
            Availability::UnsupportedVersion { .. }
        ));
    }

    #[test]
    fn lifecycle_hooks_run_once_per_transition() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();
        let mut registry = ModuleRegistry::new();

        let first = registry.register(Counter::new(&FIRST));
        registry.evaluate_availability(game.symbols());

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);

        assert!(registry.set_enabled(first, true, &mut cx));
        assert!(!registry.set_enabled(first, true, &mut cx), "already enabled");
        assert!(registry.toggle(first, &mut cx));

        let module = registry.slots[first.index()]
            .module
            .as_any()
            .downcast_ref::<Counter>()
            .unwrap();
        assert_eq!((module.enables, module.disables), (1, 1));
    }

    #[test]
    fn a_toggle_keybind_flips_on_a_fresh_press_only() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();
        let mut registry = ModuleRegistry::new();

        let first = registry.register(Counter::new(&FIRST));
        registry.evaluate_availability(game.symbols());

        // Every module gets a keybind setting without declaring one.
        assert!(registry.settings(first).find("keybind").is_some());

        let handle = registry.slots[first.index()].keybind;
        registry.settings_mut(first).set(handle, Binding::toggle(Key::F5));

        registry.handle_key(&KeyEvent::new(Key::F5, KeyState::Pressed), &game, &mut renderer);
        assert!(registry.is_enabled(first));

        let mut repeat = KeyEvent::new(Key::F5, KeyState::Pressed);
        repeat.repeat = true;
        registry.handle_key(&repeat, &game, &mut renderer);
        assert!(registry.is_enabled(first), "auto-repeat must not flip it back");

        registry.handle_key(&KeyEvent::new(Key::F5, KeyState::Released), &game, &mut renderer);
        assert!(registry.is_enabled(first), "release must not flip a toggle bind");
    }

    #[test]
    fn a_hold_keybind_follows_the_key() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();
        let mut registry = ModuleRegistry::new();

        let first = registry.register(Counter::new(&FIRST));
        registry.evaluate_availability(game.symbols());

        let handle = registry.slots[first.index()].keybind;
        registry.settings_mut(first).set(handle, Binding::hold(Key::MOUSE_4));

        registry.handle_key(
            &KeyEvent::new(Key::MOUSE_4, KeyState::Pressed),
            &game,
            &mut renderer,
        );
        assert!(registry.is_enabled(first));

        registry.handle_key(
            &KeyEvent::new(Key::MOUSE_4, KeyState::Released),
            &game,
            &mut renderer,
        );
        assert!(!registry.is_enabled(first));
    }

    #[test]
    fn config_round_trips_through_the_registry() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let config = {
            let mut registry = ModuleRegistry::new();
            let first = registry.register(Counter::new(&FIRST));
            registry.register(Counter::new(&SECOND));
            registry.evaluate_availability(game.symbols());

            let handle = registry.slots[first.index()].keybind;
            registry.settings_mut(first).set(handle, Binding::hold(Key::F8));

            let mut queue = CommandQueue::new();
            let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
            registry.set_enabled(first, true, &mut cx);

            registry.capture_config()
        };

        let mut restored = ModuleRegistry::new();
        let first = restored.register(Counter::new(&FIRST));
        restored.register(Counter::new(&SECOND));
        restored.evaluate_availability(game.symbols());

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
        assert!(restored.apply_config(&config, &mut cx).is_empty());

        assert!(restored.is_enabled(first));
        let handle = restored.slots[first.index()].keybind;
        assert_eq!(restored.settings(first).get(handle), Binding::hold(Key::F8));
    }

    #[test]
    fn a_config_for_an_unsupported_module_does_not_enable_it() {
        const NEEDS_ATTACK: &[SymbolId] = &[func::GAME_MODE_TICK.id()];

        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let mut config = Config::default();
        config.set_module("gated", ModuleState { enabled: true, settings: Snapshot::new() });

        let mut registry = ModuleRegistry::new();
        let gated = registry.register(Counter::new(&GATED).needing(NEEDS_ATTACK));
        registry.evaluate_availability(game.symbols());

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
        registry.apply_config(&config, &mut cx);

        assert!(!registry.is_enabled(gated));
    }

    #[test]
    fn a_module_that_starts_enabled_is_on_without_a_config() {
        // What a fresh install does: nothing has been saved, so each module's
        // own default is what stands.
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let mut registry = ModuleRegistry::new();
        let shown = registry.register(Counter::new(&SHOWN));
        let hidden = registry.register(Counter::new(&FIRST));
        registry.evaluate_availability(game.symbols());

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
        registry.apply_config(&Config::default(), &mut cx);

        assert!(registry.is_enabled(shown));
        assert!(!registry.is_enabled(hidden), "off is still the default for everything else");
    }

    #[test]
    fn switching_a_default_on_module_off_survives_a_restart() {
        // The whole point of the default being only a default: a saved "off"
        // has to win, or the user cannot turn the thing off at all.
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let mut config = Config::default();
        config.set_module("shown", ModuleState { enabled: false, settings: Snapshot::new() });

        let mut registry = ModuleRegistry::new();
        let shown = registry.register(Counter::new(&SHOWN));
        registry.evaluate_availability(game.symbols());

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
        registry.apply_config(&config, &mut cx);

        assert!(!registry.is_enabled(shown));
    }

    #[test]
    fn a_default_on_module_this_build_cannot_run_stays_off() {
        const NEEDS_ATTACK: &[SymbolId] = &[func::GAME_MODE_TICK.id()];

        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let mut registry = ModuleRegistry::new();
        let shown = registry.register(Counter::new(&SHOWN).needing(NEEDS_ATTACK));
        registry.evaluate_availability(game.symbols());

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
        registry.apply_config(&Config::default(), &mut cx);

        assert!(!registry.is_enabled(shown));
    }

    #[test]
    fn a_module_the_moment_forbids_cannot_be_switched_on() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let mut registry = ModuleRegistry::new();
        let mut module = Counter::new(&FIRST);
        module.permitted = false;
        let handle = registry.register(module);
        registry.evaluate_availability(game.symbols());

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);

        assert!(!registry.set_enabled(handle, true, &mut cx));
        assert!(!registry.is_enabled(handle));
    }

    #[test]
    fn a_module_is_switched_off_when_the_moment_stops_allowing_it() {
        // The case that matters: it was allowed when it was switched on, and
        // then the world it was opened in went away.
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let mut registry = ModuleRegistry::new();
        let handle = registry.register(Counter::new(&FIRST));
        registry.evaluate_availability(game.symbols());

        {
            let mut queue = CommandQueue::new();
            let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
            assert!(registry.set_enabled(handle, true, &mut cx));
        }
        assert!(registry.is_enabled(handle));

        registry.slots[handle.index()].module = Box::new({
            let mut module = Counter::new(&FIRST);
            module.permitted = false;
            module
        });

        registry.enforce_permissions(&game, &mut renderer);
        assert!(!registry.is_enabled(handle));
    }

    #[test]
    fn enforcing_leaves_a_module_that_is_still_allowed_alone() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let mut registry = ModuleRegistry::new();
        let handle = registry.register(Counter::new(&FIRST));
        registry.evaluate_availability(game.symbols());

        {
            let mut queue = CommandQueue::new();
            let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);
            registry.set_enabled(handle, true, &mut cx);
        }

        assert!(registry.enforce_permissions(&game, &mut renderer).is_empty());
        assert!(registry.is_enabled(handle));
    }

    #[test]
    fn config_entries_for_modules_that_no_longer_exist_are_reported() {
        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();

        let mut config = Config::default();
        config.set_module("removed", ModuleState::default());

        let mut registry = ModuleRegistry::new();
        registry.register(Counter::new(&FIRST));

        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(&game, &mut renderer, &mut queue, &[]);

        assert_eq!(registry.apply_config(&config, &mut cx), ["removed".to_owned()]);
    }

    #[test]
    #[should_panic(expected = "claim the identifier")]
    fn duplicate_identifiers_are_rejected() {
        let mut registry = ModuleRegistry::new();
        registry.register(Counter::new(&FIRST));
        registry.register(Counter::new(&FIRST));
    }

    #[test]
    fn unhandled_commands_are_returned_to_the_caller() {
        struct Chatty {
            settings: SettingGroup,
        }

        const CHATTY: ModuleInfo =
            ModuleInfo::new("chatty", "Chatty", "says things", Category::Client);

        impl Module for Chatty {
            fn info(&self) -> &ModuleInfo {
                &CHATTY
            }
            fn settings(&self) -> &SettingGroup {
                &self.settings
            }
            fn settings_mut(&mut self) -> &mut SettingGroup {
                &mut self.settings
            }
            fn subscribe(subscriptions: &mut Subscriptions<'_, Self>) {
                subscriptions.always::<TickEvent>();
            }
        }

        impl Handles<TickEvent> for Chatty {
            fn handle(&mut self, _event: &mut TickEvent, cx: &mut ClientContext<'_>) {
                cx.chat("hello");
            }
        }

        let game = game(SymbolTable::empty(GAME));
        let mut renderer = NullRenderer::default();
        let mut registry = ModuleRegistry::new();
        registry.register(Chatty { settings: SettingGroup::new() });

        let outstanding = registry.fire(&mut TickEvent { delta: 0.05 }, &game, &mut renderer);
        assert_eq!(outstanding, [Command::Chat("hello".to_owned())]);
    }
}
