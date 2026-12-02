//! The client: everything wired together, and the startup report.
//!
//! Startup is deliberately loud. A client that silently half-works on an
//! unknown build is worse than one that says exactly which symbols it could
//! not find, because the second can be fixed by editing a profile.

use std::time::{Duration, Instant};

use violence_core::config::{data_directory, Config, ConfigFile};
use violence_core::input::{Key, KeyState};
use violence_core::math::Vec2;
use violence_core::version::Version;
use violence_core::{debug, error, info, warn};
use violence_framework::{
    ClientContext, Command, CommandQueue, KeyEvent, ModuleRegistry, MouseAction, MouseEvent,
    RenderEvent, ScreenEvent, ScreenLayer, TextEvent, TickEvent,
};
use violence_memory::{is_instance_of, read_pointer, read_value, Address, HookRegistry, Image};
use violence_sdk::render::NullRenderer;
use violence_sdk::{
    interface_size, ClientInstance, GameContext, GameType, UiRenderContext, UiRenderer,
};
use violence_symbols::catalogue::{field, global};
use violence_symbols::{ProfileRegistry, Resolver, SymbolTable};

use crate::discovery::FieldFinder;

/// Log target for the client's own lifecycle messages.
const TARGET: &str = "client";

/// Seconds per game tick. Bedrock runs at twenty a second.
const GAME_TICK_SECONDS: f32 = 1.0 / 20.0;

/// How long the settings must sit still before they are written out.
///
/// Every change is saved, but not every change is saved *when it happens*:
/// dragging a slider rewrites a value on every frame it moves, and a client
/// that wrote a file each time would spend a real part of that drag inside the
/// filesystem, on a thread the game is waiting on. Waiting for the changes to
/// stop turns any one interaction — however long it is held — into exactly one
/// write, and three quarters of a second is far under what it takes anyone to
/// adjust a setting and then close the game.
const SETTLE_BEFORE_SAVING: Duration = Duration::from_millis(750);

/// The screen-layer labels Minecraft uses are short ASCII identifiers. Keeping
/// their bytes avoids allocating a `String` on every render callback.
const SCREEN_NAME_MAX: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ScreenName {
    bytes: [u8; SCREEN_NAME_MAX],
    length: u8,
}

impl ScreenName {
    fn read(address: Address, length: usize) -> Option<Self> {
        if length == 0 || length > SCREEN_NAME_MAX {
            return None;
        }

        let bytes = read_value::<[u8; SCREEN_NAME_MAX]>(address)?;
        bytes[..length]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            .then_some(Self { bytes, length: length as u8 })
    }

    fn text(self) -> String {
        String::from_utf8_lossy(&self.bytes[..usize::from(self.length)]).into_owned()
    }

    fn layer(self) -> ScreenLayer {
        match &self.bytes[..usize::from(self.length)] {
            b"play_screen" => ScreenLayer::Play,
            b"hud_screen" => ScreenLayer::Hud,
            b"zoom_screen" => ScreenLayer::Zoom,
            b"f3_screen" => ScreenLayer::F3,
            b"debug_screen" => ScreenLayer::Debug,
            b"toast_screen" => ScreenLayer::Toast,
            b"pause_screen" => ScreenLayer::Pause,
            _ => ScreenLayer::Other,
        }
    }
}

/// Roughly how large a `LocalPlayer` is, for searching one for a field.
///
/// Generous rather than exact — the object is a few kilobytes — but not so
/// generous that the search runs off into unrelated heap and finds something
/// that only looks right.
const PLAYER_SPAN: usize = 0x4000;

/// Roughly how large a `MinecraftUIRenderContext` is, for the same purpose.
///
/// Much smaller than the player, and deliberately so: the object is a handful
/// of pointers and a texture group, and searching past its end would turn a
/// neighbouring allocation into a plausible-looking answer.
const CONTEXT_SPAN: usize = 0x200;

/// Something about the process that is worth saying exactly once.
///
/// At sixty frames a second, a line repeated per frame is the only line in the
/// log within a minute — so each of these is logged the first time it is known
/// and then never again.
#[derive(Debug, Clone, Copy)]
enum Observation {
    /// The class the game hands over as the local player.
    PlayerClass,
    /// That the `ClientInstance` was reached, and how.
    ClientInstance,
    /// The drawing surface, its viewport, and whether its calls resolved.
    Renderer,
    /// How a cursor position in pixels becomes one in interface units.
    Pointer,
}

impl Observation {
    const fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// What the client has already said.
///
/// A set rather than a flag per observation: they are one thing — the things
/// already spoken — and keeping them apart invites the next one to be added as
/// a fifth field that somebody forgets to reset.
#[derive(Debug, Default)]
struct Reported(u8);

impl Reported {
    /// Claims the right to say `observation`. Only the first caller gets it.
    fn claim(&mut self, observation: Observation) -> bool {
        let bit = observation.bit();
        let first = self.0 & bit == 0;
        self.0 |= bit;
        first
    }

    /// Forgets an observation, so that a change to it is worth saying again.
    fn forget(&mut self, observation: Observation) {
        self.0 &= !observation.bit();
    }
}

/// When the settings on disk last agreed with the settings in memory.
///
/// The client saves by itself, so the only question worth keeping state for is
/// *when*: immediately on every change would put a file write inside a slider
/// drag, and never would lose the change. So a change starts a clock, another
/// change restarts it, and the write happens once the clock runs out.
#[derive(Debug, Default)]
struct Persistence {
    /// The registry revision the file on disk was written from.
    saved: u64,
    /// The last revision seen, and when it was first seen.
    seen: u64,
    changed_at: Option<Instant>,
}

impl Persistence {
    /// Whether the settings should be written out now.
    ///
    /// Takes the current revision rather than being told about changes,
    /// because the registry changes for several reasons — a click, a keybind,
    /// a module the moment no longer permits — and a caller that had to
    /// remember to report each one would eventually forget one.
    fn is_due(&mut self, revision: u64) -> bool {
        if revision != self.seen {
            // Still moving. The clock restarts, so one continuous interaction
            // is one write at the end of it rather than one per frame of it.
            self.seen = revision;
            self.changed_at = Some(Instant::now());
            return false;
        }

        if revision == self.saved {
            return false;
        }

        self.changed_at.is_some_and(|at| at.elapsed() >= SETTLE_BEFORE_SAVING)
    }

    /// Records that disk and memory agree at `revision`.
    fn settled(&mut self, revision: u64) {
        self.saved = revision;
        self.seen = revision;
        self.changed_at = None;
    }
}

/// Everything the client owns for as long as it is injected.
pub(crate) struct Client {
    game: GameContext,
    modules: ModuleRegistry,
    hooks: HookRegistry,
    config: ConfigFile,
    /// What the file on disk was written from, and what has happened since.
    persistence: Persistence,
    /// Used outside a render pass, where drawing is meaningless.
    idle_renderer: NullRenderer,
    /// Where the `ClientInstance` sits inside the player, once established.
    instance_within_player: FieldFinder,
    /// Where it sits inside the render context, if the stated offset is wrong.
    instance_within_context: FieldFinder,
    /// What the client has already said out loud, and so will not repeat.
    reported: Reported,
    /// How many pixels there are to an interface unit, from the last frame.
    ///
    /// The mouse arrives in pixels and modules think in interface units, and
    /// nothing but the `GuiData` knows the ratio between them.
    pixels_per_unit: f32,
    /// The most recently observed screen layer, reported only if the menu key
    /// is pressed.
    screen_layer: ScreenLayer,
    /// The corresponding game-provided name, for reporting a failed menu key.
    screen_name: Option<ScreenName>,
}

impl Client {
    /// Reads the game, picks a profile, resolves it and builds the client.
    ///
    /// # Errors
    /// Only if the process is not something this client can work with at all.
    pub(crate) fn start() -> Result<Self, StartupError> {
        let image = Image::main().map_err(|error| StartupError::Image(error.to_string()))?;
        info!(TARGET, "attached to {image}");

        let version = image.file_version().ok_or(StartupError::UnknownVersion)?;
        info!(TARGET, "game reports version {version}");

        let symbols = Self::resolve_symbols(&image, version);
        Self::report_symbols(&symbols);

        let game = GameContext::new(image, symbols);
        let mut modules = ModuleRegistry::new();
        violence_modules::register_all(&mut modules);
        modules.evaluate_availability(game.symbols());

        let mut client = Self {
            game,
            modules,
            hooks: HookRegistry::new(),
            config: ConfigFile::default_location(),
            persistence: Persistence::default(),
            idle_renderer: NullRenderer::new(Vec2::new(1920.0, 1080.0)),
            instance_within_player: FieldFinder::default(),
            instance_within_context: FieldFinder::default(),
            reported: Reported::default(),
            pixels_per_unit: 1.0,
            screen_layer: ScreenLayer::Unknown,
            screen_name: None,
        };

        // A stated offset always beats a search for one.
        if let Some(offset) = client.game.symbols().field(field::LOCAL_PLAYER_CLIENT_INSTANCE) {
            client.instance_within_player.accept(offset);
        }

        client.report_modules();
        client.load_config();

        Ok(client)
    }

    /// Chooses and resolves a symbol profile for this build.
    ///
    /// Falls back to an empty table rather than failing: with no symbols the
    /// client still runs, and every module that needs one is switched off with
    /// a reason. That is a far better failure than refusing to load.
    fn resolve_symbols(image: &Image, version: Version) -> SymbolTable {
        let (mut registry, failures) = ProfileRegistry::embedded();
        for failure in &failures {
            error!(TARGET, "built-in profile is broken: {failure}");
        }

        // A profile dropped next to the config overrides the built-in one, so
        // a shifted signature can be fixed without a rebuild.
        let external = data_directory().join("profiles");
        for failure in registry.load_directory(&external) {
            error!(TARGET, "profile in {}: {failure}", external.display());
        }

        let selection = match registry.select(version) {
            Ok(selection) => selection,
            Err(error) => {
                warn!(TARGET, "no usable profile: {error}");
                return SymbolTable::empty(version);
            }
        };

        if !selection.fit.is_exact() {
            warn!(TARGET, "{}", selection.fit);
        }
        for warning in selection.profile.warnings() {
            warn!(TARGET, "profile {}: {warning}", selection.profile.version().release_string());
        }

        // Profiles are per release, so the hotfix component is always zero
        // and printing it only invites the question of what it means.
        let lineage: Vec<String> =
            selection.profile.lineage().iter().map(|v| v.release_string()).collect();
        info!(
            TARGET,
            "using profile {} ({} entries, built from {})",
            selection.profile.version().release_string(),
            selection.profile.len(),
            lineage.join(" -> ")
        );

        Resolver::new(image, &selection.profile).resolve(version)
    }

    /// Says what resolved, loudly for anything that looks wrong.
    ///
    /// The distinction that matters is between a symbol the profile never
    /// mentions — an item of work, and normal while a version is being filled
    /// in — and one the profile claims to know and could not find, which means
    /// the profile has gone stale. Only the second is a warning; listing the
    /// first at the same volume buries it.
    fn report_symbols(symbols: &SymbolTable) {
        info!(TARGET, "{symbols}");

        for diagnostic in symbols.warnings() {
            warn!(TARGET, "{diagnostic}");
        }
        for diagnostic in symbols.broken() {
            warn!(TARGET, "{diagnostic}");
        }

        let unmentioned: Vec<&str> =
            symbols.unmentioned().map(|entry| entry.symbol.name()).collect();

        if !unmentioned.is_empty() {
            info!(TARGET, "{} symbol(s) not in the profile yet", unmentioned.len());
            // The full list is only useful when someone is filling the profile
            // in, so it goes where they will look for it and nowhere else.
            debug!(TARGET, "not in the profile: {}", unmentioned.join(", "));
        }
    }

    fn report_modules(&self) {
        for handle in self.modules.handles() {
            let info = self.modules.info(handle);
            let availability = self.modules.availability(handle);

            if availability.is_available() {
                info!(TARGET, "module {} ready", info.id);
            } else {
                warn!(TARGET, "module {} unavailable: {availability}", info.id);
            }
        }
    }

    // -- configuration -----------------------------------------------------

    fn load_config(&mut self) {
        let config = match self.config.load() {
            Ok(config) => config,
            Err(error) => {
                warn!(TARGET, "could not read the config: {error}");
                Config::default()
            }
        };

        // Split the borrow by field: the context reads the game while the
        // registry is written, and they are different parts of `self`. The
        // module snapshot has to be taken before that split, because it is the
        // registry's own and the registry is about to be borrowed mutably.
        let Self { game, modules, idle_renderer, .. } = self;
        let directory = modules.snapshot();
        let mut queue = CommandQueue::new();
        let mut cx = ClientContext::new(game, idle_renderer, &mut queue, &directory);

        for key in modules.apply_config(&config, &mut cx) {
            warn!(TARGET, "config mentions {key}, which no longer exists");
        }

        // Applying a config moves the registry's revision, and that movement
        // is the file being *obeyed* rather than the file falling behind.
        // Without this the very next tick would write back what was just read.
        self.persistence.settled(self.modules.revision());

        self.report_enabled();
    }

    /// Says which modules are actually switched on.
    ///
    /// Separate from the readiness report, and worth its own line, because
    /// "ready" and "running" are different things and only the second one puts
    /// anything on screen. Without this, a client with every module switched
    /// off looks exactly like a client whose renderer is broken.
    fn report_enabled(&self) {
        let running: Vec<&str> = self
            .modules
            .handles()
            .filter(|&handle| self.modules.is_enabled(handle))
            .map(|handle| self.modules.info(handle).id)
            .collect();

        if running.is_empty() {
            warn!(TARGET, "no modules are switched on, so nothing will be drawn");
        } else {
            info!(TARGET, "modules on: {}", running.join(", "));
        }
    }

    pub(crate) fn save_config(&mut self) {
        let config = self.modules.capture_config();
        let revision = self.modules.revision();

        match self.config.save(&config) {
            Ok(()) => {
                self.persistence.settled(revision);
                debug!(TARGET, "config saved to {}", self.config.path().display());
            }
            // Left unsettled on purpose: a failed write should be retried on
            // the next change rather than remembered as done.
            Err(error) => error!(TARGET, "could not save the config: {error}"),
        }
    }

    /// The settings to write out, if they have stopped moving.
    ///
    /// Hands back a copy rather than writing one, and that is the point: the
    /// caller writes the file with the client *released*. A save is a couple
    /// of filesystem calls, and doing them with the client held is doing them
    /// with the render thread waiting — which is a frame the interface is
    /// missing from, and a menu that flickers while things are switched.
    ///
    /// There is nothing for a person to do to make settings persist, so the
    /// only way this can be wrong is by writing too often. That is what the
    /// settle delay is for.
    pub(crate) fn pending_save(&mut self) -> Option<(ConfigFile, Config, u64)> {
        let revision = self.modules.revision();
        self.persistence
            .is_due(revision)
            .then(|| (self.config.clone(), self.modules.capture_config(), revision))
    }

    /// Records that the settings as of `revision` reached the disk.
    pub(crate) fn saved(&mut self, revision: u64) {
        self.persistence.settled(revision);
    }

    // -- driving -----------------------------------------------------------

    /// One tick of the player, straight off a game thread.
    ///
    /// The player is the client's anchor: it ticks whenever the world does, and
    /// everything else worth reaching is reachable from it.
    pub(crate) fn on_player_tick(&mut self, player: Address) {
        if !player.is_null() {
            self.observe_player(player);
        }

        self.tick(GAME_TICK_SECONDS);
    }

    /// Takes what a live player pointer can tell us.
    ///
    /// Reached from more than one hook, so it lives here rather than being
    /// written out at each call site: which hooks a build offers changes, what
    /// a player pointer is worth does not.
    fn observe_player(&mut self, player: Address) {
        // Walking into a world is the one moment the client knows the screen
        // without having read one: whatever was on top before, the player is
        // now in the world. The layer is recorded but nothing is forbidden by
        // it — a world is exactly where the menu belongs.
        if !self.game.is_in_game() {
            self.screen_layer = ScreenLayer::Play;
            self.screen_name = None;
            self.game.publish_menu_permitted(true);
        }

        // Said once. The player ticks every tick by definition, so its table
        // is where a dependable per-tick hook is going to come from; the
        // tooling needs the offset to dig into it.
        if self.reported.claim(Observation::PlayerClass) {
            self.report_vtable_of("LocalPlayer", player);
            self.report_entity_context(player);
        }

        self.game.publish_local_player(player);
        self.locate_client_instance(player);
    }

    /// Takes what a `GameMode` pointer can tell us, from whichever hook has one.
    ///
    /// Separate from the tick so that any hook handed a `GameMode` contributes
    /// the same knowledge. Which hooks fire, and how often, is a property of
    /// the build; what can be learned from the pointer is not.
    pub(crate) fn observe_game_mode(&mut self, game_mode: Address) {
        let player = self
            .game
            .symbols()
            .field(field::GAME_MODE_PLAYER)
            .filter(|_| !game_mode.is_null())
            // SAFETY: `game_mode` is the `this` the game just passed, and the
            // offset came from a profile describing this build's layout.
            .map(|offset| unsafe { game_mode.field(offset).deref() });

        match player {
            Some(player) if !player.is_null() => self.observe_player(player),
            _ => {
                self.game.clear_local_player();
                self.game.clear_client_instance();
            }
        }
    }

    /// Says whether the component system was reached, and what it holds.
    ///
    /// The chain is five pointers deep — actor, registry, pool map, storage,
    /// dense array — and every link was read out of the game's own code rather
    /// than measured on a live object, so it deserves a check that does not
    /// depend on believing the transcription.
    ///
    /// There are two, and they are independent. The context holds the owning
    /// registry and the `entt` registry inside it, which must differ by
    /// exactly the offset of that member; and a position is a number a person
    /// standing in a world can simply read off the F3 screen and compare.
    fn report_entity_context(&self, player: Address) {
        let actor = self.game.actor(player);

        let Some(context) = actor.entity_context() else {
            info!(TARGET, "no EntityContext offset for this build; using the inline fields");
            return;
        };

        let Some(entity) = context.entity() else {
            warn!(TARGET, "EntityContext at {}: not readable", context.address());
            return;
        };

        if !context.is_consistent() {
            warn!(
                TARGET,
                "EntityContext at {}: the two registry pointers disagree, so the layout is wrong for this build",
                context.address()
            );
            return;
        }

        info!(TARGET, "EntityContext at {}: entity {:#x}", context.address(), entity.get());

        let (Some(position), Some(velocity)) = (actor.position(), actor.velocity()) else {
            warn!(TARGET, "the component system is reachable but the player has no movement state");
            return;
        };

        info!(
            TARGET,
            "player at {position}, moving {velocity}, on ground: {:?}",
            actor.is_on_ground()
        );

        // Three more pools, each independently checkable by eye: a player's
        // box is 0.6 blocks across and 1.8 tall, and the game mode is the one
        // they chose. `None` here means that pool was not reached, which is a
        // different failure from the chain being wrong.
        info!(
            TARGET,
            "hitbox {:?}, game mode {:?}, runtime id {:?}",
            actor.size(),
            actor.game_type().map(GameType::name),
            actor.runtime_id()
        );
    }

    /// Checks the route to `GuiData`, then uses it.
    ///
    /// The chain to the chat log is three offsets deep and none of them was
    /// derived here — they come from another project's per-version table. The
    /// screen size and GUI scale sit at the far end of that chain and have
    /// values anybody can recognise as right or wrong, which makes reading
    /// them the cheapest available proof that the route is sound.
    ///
    /// So they are read *first*, and the greeting is only sent if they look
    /// like a real window. Getting this wrong the other way round means
    /// calling a game function with a `this` that might be anything, and being
    /// told by the crash.
    fn greet_through_gui(&self) {
        let Some(gui) = self.game.gui_data() else {
            warn!(TARGET, "GuiData: nothing readable at the offset the profile gives");
            return;
        };

        let (Some(size), Some(scale)) = (gui.screen_size(), gui.gui_scale()) else {
            warn!(TARGET, "GuiData at {}: could not read screen size or scale", gui.address());
            return;
        };

        if !gui.looks_plausible() {
            warn!(
                TARGET,
                "GuiData at {}: screen {size}, gui scale {scale} — implausible, so one of the offsets is wrong; not calling into it",
                gui.address()
            );
            return;
        }

        info!(
            TARGET,
            "GuiData at {}: screen {size}, gui scale {scale} — chain looks right",
            gui.address()
        );

        self.say(&format!("§dViolence §7{} §floaded", env!("CARGO_PKG_VERSION")));
    }

    /// Puts a line in the game's chat, or in the log if the game cannot take it.
    ///
    /// Never silent: a module that asked to say something and was ignored is a
    /// bug report waiting to happen, so the message goes somewhere either way.
    ///
    /// Only correct from a game thread, which every caller is — the hooks, and
    /// [`Self::settle`] which only they reach. That is why it takes no `unsafe`
    /// of its own to call.
    fn say(&self, message: &str) {
        // SAFETY: every path here starts in a hook, so this is a game thread.
        match unsafe { self.game.chat(message) } {
            Ok(()) => debug!("chat", "{message}"),
            Err(error) => info!("chat", "{message} (not shown in game: {error})"),
        }
    }

    /// Reports the virtual table of a live object, as an image offset.
    ///
    /// The offset is the useful part: it is what the tooling takes to dump the
    /// table and work out which slot is which. Finding the concrete `GameMode`
    /// this way is what got the tick hook working, so it is worth doing for
    /// any object the client gets hold of and does not yet understand.
    pub(crate) fn report_vtable_of(&self, what: &str, object: Address) {
        let Some(vptr) = read_pointer(object) else {
            warn!(TARGET, "{what} at {object} is not readable");
            return;
        };

        if let Some(rva) = self.game.image().rva_of(vptr) {
            info!(TARGET, "{what} vtable is at rva {rva} (object {object})");
        } else {
            warn!(TARGET, "{what} vtable {vptr} is outside the game image");
        }
    }

    /// Reports which class a live `GameMode` actually is.
    ///
    /// An object's first field is its primary vtable pointer, so this settles
    /// whether the game is using the class whose table the profile names, or a
    /// class derived from it — which would explain a hook on a base method
    /// never firing, because the derived class overrode it.
    pub(crate) fn report_game_mode_class(&self, game_mode: Address) {
        let Some(vptr) = read_pointer(game_mode) else {
            warn!(TARGET, "GameMode at {game_mode} is not readable");
            return;
        };

        match self.game.symbols().global(global::GAME_MODE_VTABLE) {
            Some(known) if known == vptr => {
                info!(TARGET, "GameMode uses the vtable the profile names ({vptr})");
            }
            Some(known) => {
                warn!(
                    TARGET,
                    "GameMode uses vtable {vptr}, but the profile names {known}: \
                     the live object is a derived class, so base-class hooks will not fire"
                );
                self.report_vtable_offset(vptr, known);
            }
            None => info!(TARGET, "GameMode vtable is {vptr}; the profile names none"),
        }
    }

    /// States where an unexpected vtable sits relative to the known one, which
    /// is the first thing anybody looking it up in the tools will want.
    fn report_vtable_offset(&self, actual: Address, known: Address) {
        let image = self.game.image();
        if let (Some(actual), Some(known)) = (image.rva_of(actual), image.rva_of(known)) {
            info!(TARGET, "  live vtable is at rva {actual}, the profile's at {known}");
        } else {
            warn!(TARGET, "  the live vtable is not inside the game image");
        }
    }

    /// Walks from the player to the `ClientInstance` that owns it.
    ///
    /// The offset comes from the profile when it is known. When it is not, the
    /// player is searched once for a pointer to an object carrying the
    /// `ClientInstance` vtable — an identity no other class can fake — and the
    /// answer is logged so it can be written into the profile.
    fn locate_client_instance(&mut self, player: Address) {
        let Some(vtable) = self.game.symbols().global(global::CLIENT_INSTANCE_VTABLE) else {
            return;
        };

        if self.instance_within_player.offset().is_none() {
            self.instance_within_player.search(
                "LocalPlayer::clientInstance",
                player,
                PLAYER_SPAN,
                vtable,
            );
        }

        let Some(offset) = self.instance_within_player.offset() else {
            return;
        };

        // Confirmed every tick, not just when it was found: the player object
        // is reused across worlds, and a stale pointer is worse than none.
        match read_pointer(player.field(offset)) {
            Some(instance) if is_instance_of(instance, vtable) => {
                self.game.publish_client_instance(instance);

                // Said once. Reaching the ClientInstance is what the chat and
                // the renderer both wait on, so whether it worked should not
                // have to be inferred from the absence of a complaint — and
                // the greeting has to follow the publish, because that is how
                // the context reaches the GuiData.
                if self.reported.claim(Observation::ClientInstance) {
                    info!(TARGET, "ClientInstance found at {instance} (player +{offset:#x})");
                    self.greet_through_gui();
                }
            }
            _ => self.game.clear_client_instance(),
        }
    }

    /// One game tick.
    pub(crate) fn tick(&mut self, delta: f32) {
        // Before the event, so a module the moment no longer allows does not
        // get one more tick to act on.
        let outstanding =
            self.modules.enforce_permissions(&self.game, &mut self.idle_renderer);
        self.settle(outstanding);

        let mut event = TickEvent { delta };
        self.fire(&mut event);
    }

    /// One frame, with nothing to draw on.
    ///
    /// Fired by the timer when the render hook is not delivering frames. Every
    /// module still gets its frame-driven state moved along; only the pixels
    /// are missing.
    pub(crate) fn render(&mut self, partial_ticks: f32) {
        let mut event = RenderEvent { partial_ticks };
        self.fire(&mut event);
    }

    /// One frame, drawn through the game's own user-interface renderer.
    ///
    /// The viewport is in interface units rather than pixels, because that is
    /// what the game measures a `RectangleArea` in — so a module laying itself
    /// out against `renderer.viewport()` lands where it meant to at any GUI
    /// scale. Without those two numbers there is no coordinate system to draw
    /// in, so the frame is skipped rather than guessed at — and said out loud
    /// once, because a frame that silently does nothing is indistinguishable
    /// from a client that is not running.
    ///
    /// `partial_ticks` is zero: the client has no tick clock on this thread,
    /// and the interpolated positions it would have been used for come out of
    /// the entity's own render-position component already.
    ///
    /// # Safety
    /// `context` must be the `MinecraftUIRenderContext` the render hook was
    /// handed, and this must run inside that call, on the game's thread.
    pub(crate) unsafe fn render_through(&mut self, view: Address, context: Address) {
        let (layer, name) = self.screen_layer(view);
        // `toast_screen` is the notification layer drawn over every screen,
        // and `debug_screen` is an overlay of the same kind. dll-oss ignores
        // both when tracking the top screen; otherwise they would overwrite
        // `play_screen` every frame and make a world-only menu impossible.
        //
        // `Unknown` is ignored for the same reason and one more: it is what
        // comes back when the offsets this walk needs are missing from the
        // profile, and a build that cannot read its screens must keep the
        // menu it would have had rather than lose it to a failed read.
        if !matches!(layer, ScreenLayer::Toast | ScreenLayer::Debug | ScreenLayer::Unknown)
            && layer != self.screen_layer
        {
            self.screen_layer = layer;
            self.screen_name = name;
            self.game.publish_menu_permitted(layer.permits_menu());
            self.fire(&mut ScreenEvent { layer });
        }

        // Pause is the one layer that must not receive the client's overlay:
        // it owns the cursor and the menu has just been closed above. Other
        // layer names remain drawable because their ordering varies between
        // Bedrock builds; suppressing them can leave the interface invisible.
        if layer == ScreenLayer::Pause {
            return;
        }

        let Some(instance) = self.context_instance(context) else {
            self.report_not_drawing("the render context holds no ClientInstance");
            return;
        };

        let Some(viewport) = self.interface_viewport(instance) else {
            self.report_not_drawing("the ClientInstance yields no screen size and GUI scale");
            return;
        };

        // Published from here because this is where it is known: the client's
        // own renderer draws on a back buffer measured in pixels and has no
        // way to ask what the game's interface units are worth.
        violence_render::swapchain::set_interface_size(viewport);
        self.remember_scale(instance, viewport);

        // And once that renderer is drawing, this one stands down. Both at
        // once would put every module on screen twice.
        if violence_render::swapchain::is_drawing() {
            return;
        }

        let outstanding = {
            let Self { game, modules, reported, .. } = self;

            // SAFETY: delegated to this method's own contract.
            let surface = unsafe { UiRenderContext::new(context, game.symbols()) };

            // Said once, with everything needed to tell "drew nothing" from
            // "drew something nobody can see": where the surface is, how big
            // it thinks the screen is, and whether the two calls resolved.
            if reported.claim(Observation::Renderer) {
                info!(
                    TARGET,
                    "drawing through {context}: ClientInstance {instance},                      viewport {viewport}, draw calls {}",
                    if surface.is_usable() { "resolved" } else { "MISSING from the profile" }
                );
            }

            if !surface.is_usable() {
                return;
            }

            let mut renderer = UiRenderer::new(surface, viewport);
            let mut event = RenderEvent { partial_ticks: 0.0 };
            let outstanding = modules.fire(&mut event, game, &mut renderer);

            // Text is only queued by drawing it; this is what submits the
            // queue. It has to happen while the context is still the one the
            // game handed over, so it belongs here rather than anywhere the
            // borrow could have ended.
            //
            // SAFETY: delegated to this method's own contract.
            unsafe { renderer.finish() };

            outstanding
        };

        self.settle(outstanding);
    }

    /// One frame, drawn on the game's own back buffer.
    ///
    /// The renderer belongs to the caller and is valid only for this call, so
    /// nothing here keeps it. `partial_ticks` is zero for the same reason it
    /// is in [`Self::render_through`]: interpolated positions come out of the
    /// entity's render-position component rather than out of a clock.
    pub(crate) fn render_on(&mut self, renderer: &mut dyn violence_sdk::render::Renderer) {
        let outstanding = {
            let Self { game, modules, .. } = self;
            let mut event = RenderEvent { partial_ticks: 0.0 };
            modules.fire(&mut event, game, renderer)
        };

        self.settle(outstanding);
    }

    /// The `ClientInstance` the render context is holding.
    ///
    /// Taken from the context rather than from the player on purpose: every
    /// frame carries one, world loaded or not, so the client can draw in the
    /// menu — where there is no player to walk from at all.
    ///
    /// The stated offset is checked rather than trusted. No other class begins
    /// with the `ClientInstance` vtable, so the check is exact and free, and
    /// an offset carried over from another build fails it instead of handing
    /// back a pointer to something else. A failure falls through to a search
    /// of the object, which logs whatever it settles on in the form a profile
    /// wants.
    fn context_instance(&mut self, context: Address) -> Option<Address> {
        let vtable = self.game.symbols().global(global::CLIENT_INSTANCE_VTABLE)?;

        let stated = self.game.symbols().field(field::MINECRAFT_UIRENDER_CONTEXT_CLIENT_INSTANCE);
        if let Some(instance) = stated.and_then(|offset| instance_at(context, offset, vtable)) {
            return Some(instance);
        }

        let offset = self.instance_within_context.search(
            "MinecraftUIRenderContext::clientInstance",
            context,
            CONTEXT_SPAN,
            vtable,
        )?;

        instance_at(context, offset, vtable)
    }

    /// Identifies just the layers whose meaning changes client behaviour.
    ///
    /// The layer name is an MSVC `std::string`. Both names we need fit its
    /// inline storage, so this intentionally reads only that fixed buffer;
    /// it never follows a game-owned string allocation.
    fn screen_layer(&self, view: Address) -> (ScreenLayer, Option<ScreenName>) {
        let symbols = self.game.symbols();
        let Some(tree_offset) = symbols.field(field::SCREEN_VIEW_VISUAL_TREE) else {
            return (ScreenLayer::Unknown, None);
        };
        let Some(root_offset) = symbols.field(field::VISUAL_TREE_ROOT) else {
            return (ScreenLayer::Unknown, None);
        };
        let Some(name_offset) = symbols.field(field::UICONTROL_LAYER_NAME) else {
            return (ScreenLayer::Unknown, None);
        };

        let Some(tree) = read_pointer(view.field(tree_offset)) else {
            return (ScreenLayer::Unknown, None);
        };
        let Some(root) = read_pointer(tree.field(root_offset)) else {
            return (ScreenLayer::Unknown, None);
        };

        let name = root.field(name_offset);
        let Some(length) = read_value::<usize>(name.field(16)) else {
            return (ScreenLayer::Unknown, None);
        };
        let Some(name) = ScreenName::read(name, length) else {
            return (ScreenLayer::Unknown, None);
        };

        (name.layer(), Some(name))
    }

    /// A mouse event, straight off a game thread.
    ///
    /// Returns whether a module claimed it, in which case the caller must not
    /// pass it to the game. The position arrives in pixels and is converted
    /// here, so that a module never sees a coordinate in units it does not
    /// draw in.
    pub(crate) fn mouse(&mut self, x: f32, y: f32, action: MouseAction) -> bool {
        // A ratio of zero or worse would send every cursor position to
        // infinity, and a menu whose controls are all at infinity is a menu
        // where nothing can be clicked. One means "pixels are units", which is
        // what the client assumed before any frame told it otherwise.
        let ratio = if self.pixels_per_unit.is_finite() && self.pixels_per_unit > 0.0 {
            self.pixels_per_unit
        } else {
            1.0
        };
        let position = Vec2::new(x / ratio, y / ratio);

        // Said once, because "the menu draws but nothing can be clicked" and
        // "the menu is not being drawn" look identical from the outside, and
        // only this line tells them apart: it is the conversion between the
        // pixels the game reports a cursor in and the units the menu was laid
        // out in, which is the only place the two can disagree.
        if self.reported.claim(Observation::Pointer) {
            info!(
                TARGET,
                "pointer: {x}x{y} pixels -> {position} units ({ratio} pixels per unit)"
            );
        }
        let mut event = MouseEvent::new(position, action);

        let outstanding = self.modules.fire(&mut event, &self.game, &mut self.idle_renderer);
        self.settle(outstanding);

        violence_framework::Event::is_consumed(&event)
    }

    /// Notes how many pixels an interface unit is worth.
    fn remember_scale(&mut self, instance: Address, viewport: Vec2) {
        let Some(gui) = ClientInstance::new(instance, self.game.symbols()).gui_data() else {
            return;
        };

        if let Some(screen) = gui.screen_size().filter(|screen| screen.x > 0.0) {
            if viewport.x > 0.0 {
                let ratio = screen.x / viewport.x;

                // A changed ratio means the window was resized or the GUI
                // scale was moved, and the next pointer report is worth having.
                if (ratio - self.pixels_per_unit).abs() > 0.001 {
                    self.reported.forget(Observation::Pointer);
                }
                self.pixels_per_unit = ratio;
            }
        }
    }

    /// The drawable area in the game's interface units.
    fn interface_viewport(&self, instance: Address) -> Option<Vec2> {
        let gui = ClientInstance::new(instance, self.game.symbols()).gui_data()?;
        interface_size(gui.screen_size()?, gui.gui_scale()?)
    }

    /// Complains once that a frame produced nothing, and why.
    ///
    /// Once rather than per frame: at sixty frames a second the reason would
    /// be the only thing in the log within a minute.
    fn report_not_drawing(&mut self, reason: &str) {
        if !self.reported.claim(Observation::Renderer) {
            return;
        }

        warn!(TARGET, "nothing will be drawn: {reason}");
    }

    /// A key or button changed state.
    ///
    /// Modules see the key before the keybinds do, so an open menu can claim
    /// what it navigates with. Without that ordering, the arrow key that moves
    /// a menu's selection would also fire whatever keybind happens to sit on
    /// it, which is a collision the user cannot see coming.
    /// Returns whether a module claimed the key, in which case the caller
    /// must not pass it on to the game.
    pub(crate) fn key(&mut self, key: Key, state: KeyState) -> bool {
        self.key_event(key, state, false)
    }

    pub(crate) fn key_repeat(&mut self, key: Key) -> bool {
        self.key_event(key, KeyState::Pressed, true)
    }

    fn key_event(&mut self, key: Key, state: KeyState, repeat: bool) -> bool {
        if !repeat && key == Key::INSERT && state.is_pressed() {
            let label = self.screen_name.map_or_else(
                || {
                    if self.screen_layer == ScreenLayer::Play {
                        "play_screen".to_owned()
                    } else {
                        "unavailable".to_owned()
                    }
                },
                ScreenName::text,
            );
            info!(TARGET, "menu requested on screen: {label} ({:?})", self.screen_layer);
        }
        let mut event = KeyEvent::new(key, state);
        event.repeat = repeat;

        let outstanding = self.modules.fire(&mut event, &self.game, &mut self.idle_renderer);
        self.settle(outstanding);

        if violence_framework::Event::is_consumed(&event) {
            return true;
        }

        let outstanding = self.modules.handle_key(&event, &self.game, &mut self.idle_renderer);
        self.settle(outstanding);
        false
    }

    /// A character already translated by Windows according to the current
    /// keyboard layout.
    pub(crate) fn text(&mut self, character: char) -> bool {
        let mut event = TextEvent::new(character);
        self.fire(&mut event);
        violence_framework::Event::is_consumed(&event)
    }

    fn fire<E: violence_framework::Event>(&mut self, event: &mut E) {
        let outstanding = self.modules.fire(event, &self.game, &mut self.idle_renderer);
        self.settle(outstanding);
    }

    /// Carries out the commands the registry handed back.
    ///
    /// Only ever reached from a hook, which is what makes talking to the game
    /// from here allowed.
    fn settle(&mut self, commands: Vec<Command>) {
        for command in commands {
            match command {
                Command::Chat(message) => self.say(&message),
                Command::SaveConfig => self.save_config(),
                // Module toggles and setting writes are the registry's own
                // business and never reach here.
                Command::SetEnabled { .. } | Command::Toggle { .. } | Command::SetSetting { .. } => {}
            }
        }
    }

    /// The running game.
    pub(crate) fn game(&self) -> &GameContext {
        &self.game
    }

    pub(crate) fn modules(&self) -> &ModuleRegistry {
        &self.modules
    }

    pub(crate) fn hooks_mut(&mut self) -> &mut HookRegistry {
        &mut self.hooks
    }

    /// Switches everything off and removes every hook.
    pub(crate) fn shutdown(&mut self) {
        self.save_config();

        {
            let Self { game, modules, idle_renderer, .. } = self;
            let directory = modules.snapshot();
            let mut queue = CommandQueue::new();
            let mut cx = ClientContext::new(game, idle_renderer, &mut queue, &directory);
            modules.disable_all(&mut cx);
        }

        for failure in self.hooks.detach_all() {
            error!(TARGET, "could not detach a hook: {failure}");
        }

        // The mixer may still be part-way through a notification's chime, and
        // there is no reason to leave one sounding for a client that is gone.
        violence_ui::sound::silence();

        info!(TARGET, "shut down cleanly");
    }
}

impl core::fmt::Debug for Client {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("Client")
            .field("version", &self.game.version())
            .field("modules", &self.modules.len())
            .field("hooks", &self.hooks.len())
            // The profile store and idle renderer say nothing useful here.
            .finish_non_exhaustive()
    }
}

/// The object a field points at, if it is a `ClientInstance`.
///
/// Two failures collapse into `None` here and that is the intent: an offset
/// that is not readable and an offset that reads back something which is not
/// a `ClientInstance` are equally unusable, and the caller does the same
/// thing about both.
fn instance_at(object: Address, offset: usize, vtable: Address) -> Option<Address> {
    read_pointer(object.field(offset)).filter(|&candidate| is_instance_of(candidate, vtable))
}

/// Classifies the small screen-layer names that fit inside MSVC's string
/// buffer. Kept separate from the memory walk so the important comparison is
/// testable without a game process.
#[cfg(test)]
fn screen_layer_from_inline_name(bytes: &[u8; 12], length: usize) -> ScreenLayer {
    let Some(name) = bytes.get(..length) else {
        return ScreenLayer::Other;
    };

    match name {
        b"play_screen" => ScreenLayer::Play,
        b"hud_screen" => ScreenLayer::Hud,
        b"zoom_screen" => ScreenLayer::Zoom,
        b"f3_screen" => ScreenLayer::F3,
        b"debug_screen" => ScreenLayer::Debug,
        b"toast_screen" => ScreenLayer::Toast,
        b"pause_screen" => ScreenLayer::Pause,
        _ => ScreenLayer::Other,
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::*;

    /// A moment far enough back that the settle delay has run out.
    ///
    /// Reached for rather than slept through: the delay is the behaviour under
    /// test, not something a test should sit and wait for.
    fn long_enough_ago() -> Instant {
        Instant::now().checked_sub(SETTLE_BEFORE_SAVING).expect("the clock started long ago")
    }

    /// A store that has just written revision `revision`.
    fn saved_at(revision: u64) -> Persistence {
        let mut persistence = Persistence::default();
        persistence.settled(revision);
        persistence
    }

    #[test]
    fn settings_that_have_not_changed_are_never_rewritten() {
        let mut persistence = saved_at(7);
        assert!(!persistence.is_due(7));
        assert!(!persistence.is_due(7));
    }

    #[test]
    fn a_change_does_not_write_the_instant_it_happens() {
        let mut persistence = saved_at(1);

        // The first sight of a new revision starts the clock and nothing else.
        // Writing here is what would put a file write inside a slider drag.
        assert!(!persistence.is_due(2));
    }

    #[test]
    fn a_change_is_written_once_it_has_stopped() {
        let mut persistence = saved_at(1);
        persistence.is_due(2);

        persistence.changed_at = Some(long_enough_ago());
        assert!(persistence.is_due(2));
    }

    #[test]
    fn a_change_still_arriving_keeps_pushing_the_write_back() {
        let mut persistence = saved_at(1);
        persistence.is_due(2);
        persistence.changed_at = Some(long_enough_ago());

        // A drag: the revision moves again before the clock ran out, so the
        // clock restarts and the whole drag stays one write.
        assert!(!persistence.is_due(3));
        assert!(!persistence.is_due(3));
    }

    #[test]
    fn writing_settles_the_store_until_the_next_change() {
        let mut persistence = saved_at(1);
        persistence.is_due(2);
        persistence.changed_at = Some(long_enough_ago());
        assert!(persistence.is_due(2));

        persistence.settled(2);
        assert!(!persistence.is_due(2), "the same revision must not be written twice");
    }

    #[test]
    fn a_failed_write_is_tried_again() {
        // `settled` is only called on success, so an unsettled store keeps
        // reporting the change as outstanding.
        let mut persistence = saved_at(1);
        persistence.is_due(2);
        persistence.changed_at = Some(long_enough_ago());

        assert!(persistence.is_due(2));
        assert!(persistence.is_due(2), "nothing recorded the write, so it is still due");
    }

    #[test]
    fn loading_a_config_is_not_a_reason_to_write_it_back() {
        // Applying a config moves the registry's revision. Settling on that
        // revision is what stops the next tick saving what was just read.
        let mut persistence = Persistence::default();
        persistence.settled(42);

        assert!(!persistence.is_due(42));
    }
}

#[cfg(test)]
mod screen_layer_tests {
    use super::*;

    #[test]
    fn inline_layer_names_distinguish_hud_pause_and_other() {
        assert_eq!(screen_layer_from_inline_name(b"hud_screen\0\0", 10), ScreenLayer::Hud);
        assert_eq!(screen_layer_from_inline_name(b"play_screen\0", 11), ScreenLayer::Play);
        assert_eq!(screen_layer_from_inline_name(b"zoom_screen\0", 11), ScreenLayer::Zoom);
        assert_eq!(screen_layer_from_inline_name(b"f3_screen\0\0\0", 9), ScreenLayer::F3);
        assert_eq!(screen_layer_from_inline_name(b"debug_screen", 12), ScreenLayer::Debug);
        assert_eq!(screen_layer_from_inline_name(b"toast_screen", 12), ScreenLayer::Toast);
        assert_eq!(screen_layer_from_inline_name(b"pause_screen", 12), ScreenLayer::Pause);
        assert_eq!(screen_layer_from_inline_name(b"inventory\0\0\0", 9), ScreenLayer::Other);
        assert_eq!(screen_layer_from_inline_name(b"pause_screen", 13), ScreenLayer::Other);
    }
}

/// Why the client could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartupError {
    /// The host process is not a PE this client understands.
    Image(String),
    /// The executable carries no version resource, so no profile applies.
    UnknownVersion,
}

impl core::fmt::Display for StartupError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Image(reason) => write!(formatter, "cannot read the host image: {reason}"),
            Self::UnknownVersion => {
                formatter.write_str("the host has no version resource; is this Minecraft?")
            }
        }
    }
}

impl std::error::Error for StartupError {}
