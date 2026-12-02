//! What a module is.
//!
//! A module declares who it is, what it can be configured with, which builds
//! of the game it works on, and which events it wants. Everything else — when
//! it runs, whether it is allowed to, how its settings are saved — is the
//! registry's problem.
//!
//! ```ignore
//! struct Zoom {
//!     settings: SettingGroup,
//!     amount: Handle<kind::Decimal>,
//! }
//!
//! impl Module for Zoom {
//!     fn info(&self) -> &ModuleInfo { &INFO }
//!     fn settings(&self) -> &SettingGroup { &self.settings }
//!     fn settings_mut(&mut self) -> &mut SettingGroup { &mut self.settings }
//!
//!     fn required_symbols(&self) -> &'static [SymbolId] { &REQUIRED }
//!
//!     fn subscribe(subscriptions: &mut Subscriptions<'_, Self>) {
//!         subscriptions.on::<TickEvent>();
//!     }
//! }
//!
//! impl Handles<TickEvent> for Zoom {
//!     fn handle(&mut self, _event: &mut TickEvent, cx: &mut ClientContext<'_>) { .. }
//! }
//! ```

use core::any::Any;
use core::fmt;

use violence_core::input::Key;
use violence_core::setting::{kind, Binding, Handle, SettingGroup};
use violence_core::version::{Version, VersionRequirement};
use violence_symbols::{SymbolId, SymbolTable};

use violence_sdk::GameContext;

use crate::context::ClientContext;
use crate::dispatch::Subscriptions;

/// Where a module appears in the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Combat,
    Movement,
    Visual,
    Interface,
    Utility,
    Client,
}

impl Category {
    /// Every category, in the order the menu shows them.
    pub const ALL: [Self; 6] = [
        Self::Combat,
        Self::Movement,
        Self::Visual,
        Self::Interface,
        Self::Utility,
        Self::Client,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Combat => "Combat",
            Self::Movement => "Movement",
            Self::Visual => "Visual",
            Self::Interface => "Interface",
            Self::Utility => "Utility",
            Self::Client => "Client",
        }
    }

    /// The three-letter form a narrow column has room for.
    ///
    /// Fixed width on purpose: a column of codes that are all the same length
    /// needs no measuring and stays aligned whatever the font does.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Combat => "CMB",
            Self::Movement => "MOV",
            Self::Visual => "VIS",
            Self::Interface => "INT",
            Self::Utility => "UTL",
            Self::Client => "CLI",
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// A module's identity. Declared once, as a constant, per module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleInfo {
    /// Stable identifier used by the config file and by other modules.
    /// Never change it; the display name is what gets renamed.
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub category: Category,
    /// The key the module binds to out of the box.
    pub default_key: Key,
    /// Whether the module is on before anyone has said otherwise.
    ///
    /// Only what the config is silent about: a saved state always wins, so
    /// switching a module off stays switched off across restarts.
    pub starts_enabled: bool,
    /// Whether switching this module on or off is worth telling anyone about.
    ///
    /// True for almost everything: a module going on is a change to how the
    /// game behaves, and the client says so. It is false for a module that is
    /// *itself* the announcement — a menu appearing on screen has already told
    /// you it is open, and a notice saying "Menu enabled" over the top of it is
    /// the client talking about itself.
    pub announced: bool,
}

impl ModuleInfo {
    pub const fn new(
        id: &'static str,
        name: &'static str,
        description: &'static str,
        category: Category,
    ) -> Self {
        Self {
            id,
            name,
            description,
            category,
            default_key: Key::NONE,
            starts_enabled: false,
            announced: true,
        }
    }

    /// Keeps the client quiet about this module going on and off.
    #[must_use]
    pub const fn unannounced(self) -> Self {
        Self { announced: false, ..self }
    }

    /// Gives the module a default keybind.
    #[must_use]
    pub const fn bound_to(self, key: Key) -> Self {
        Self { default_key: key, ..self }
    }

    /// Switches the module on for anyone who has not configured it.
    ///
    /// Off is the right default for almost everything — a module that acts on
    /// the game should be something the user asked for. It is the wrong
    /// default for a client whose whole visible output is optional, because
    /// then a fresh install shows nothing and looks broken.
    #[must_use]
    pub const fn enabled_by_default(self) -> Self {
        Self { starts_enabled: true, ..self }
    }
}

/// Why a module can or cannot run on this build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// Everything the module needs is present.
    Available,
    /// The module declared it does not support this version.
    UnsupportedVersion { required: VersionRequirement, game: Version },
    /// Symbols the module needs did not resolve for this build.
    MissingSymbols(Vec<SymbolId>),
    /// Every route to something the module needs is broken on this build.
    ///
    /// Each entry is one route and what it was short of, because which route
    /// came closest is the useful thing to know when fixing a profile.
    NoRoute(Vec<Vec<SymbolId>>),
}

impl Availability {
    pub const fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    /// Works out whether a module can run, given what resolved.
    pub fn evaluate(module: &dyn Module, symbols: &SymbolTable) -> Self {
        let game = symbols.game_version();
        let required = module.compatibility();

        if !required.matches(game) {
            return Self::UnsupportedVersion { required, game };
        }

        let missing = symbols.missing_from(module.required_symbols());
        if !missing.is_empty() {
            return Self::MissingSymbols(missing);
        }

        let routes = module.alternative_symbols();
        if routes.is_empty() {
            return Self::Available;
        }

        let shortfalls: Vec<Vec<SymbolId>> =
            routes.iter().copied().map(|route| symbols.missing_from(route)).collect();

        if shortfalls.iter().any(Vec::is_empty) {
            Self::Available
        } else {
            Self::NoRoute(shortfalls)
        }
    }
}

impl fmt::Display for Availability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Available => formatter.write_str("available"),
            Self::UnsupportedVersion { required, game } => {
                write!(formatter, "needs {required}, running {game}")
            }
            Self::MissingSymbols(missing) => {
                write!(formatter, "missing {} symbol(s): ", missing.len())?;
                write_symbols(formatter, missing)
            }
            Self::NoRoute(shortfalls) => {
                formatter.write_str("no usable route")?;
                for (index, missing) in shortfalls.iter().enumerate() {
                    write!(formatter, "; route {} missing ", index + 1)?;
                    write_symbols(formatter, missing)?;
                }
                Ok(())
            }
        }
    }
}

/// Lists symbols, cut off before a long list stops being readable.
fn write_symbols(formatter: &mut fmt::Formatter<'_>, symbols: &[SymbolId]) -> fmt::Result {
    const SHOWN: usize = 4;

    for (index, symbol) in symbols.iter().take(SHOWN).enumerate() {
        if index > 0 {
            formatter.write_str(", ")?;
        }
        write!(formatter, "{symbol}")?;
    }

    if symbols.len() > SHOWN {
        write!(formatter, ", and {} more", symbols.len() - SHOWN)?;
    }

    Ok(())
}

/// Lets the dispatcher get back to a module's concrete type.
///
/// Blanket-implemented; no module ever writes this.
pub trait AsAny: Any {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

impl<T: Any> AsAny for T {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// A unit of client behaviour.
pub trait Module: AsAny + Send {
    /// Who this module is. Return a reference to a constant.
    fn info(&self) -> &ModuleInfo;

    fn settings(&self) -> &SettingGroup;
    fn settings_mut(&mut self) -> &mut SettingGroup;

    /// Which builds of the game this module works on.
    ///
    /// Most modules leave this alone and let their symbol requirements decide:
    /// declaring a version range is for behaviour that changed even though the
    /// symbols did not.
    fn compatibility(&self) -> VersionRequirement {
        VersionRequirement::any()
    }

    /// Symbols the module cannot work without.
    ///
    /// The registry checks these against what resolved and refuses to enable
    /// the module if any are missing — which is what makes an unsupported
    /// build produce a disabled module with a reason rather than a crash.
    fn required_symbols(&self) -> &'static [SymbolId] {
        &[]
    }

    /// Routes to what the module needs, of which one has to resolve whole.
    ///
    /// Some of what the game offers is reachable more than one way, and which
    /// ways exist is a property of the build: a position is a field on older
    /// releases and a component on newer ones. A module that copes with either
    /// lists both here and stays available as long as one survives, where
    /// putting every symbol in [`Self::required_symbols`] would switch it off
    /// on every build in existence.
    ///
    /// Each slice is one complete route; an empty outer slice — the default —
    /// means the module has no such choice to make. This is deliberately one
    /// choice rather than several: a module needing two independent either/ors
    /// is a module doing two jobs.
    fn alternative_symbols(&self) -> &'static [&'static [SymbolId]] {
        &[]
    }

    /// Whether the module may run *right now*.
    ///
    /// Different from availability, and the difference is the whole point of
    /// having both. Availability asks whether this build of the game has what
    /// the module needs, is answered once, and does not change. This asks
    /// whether the moment is right, is answered continuously, and does.
    ///
    /// A module that says no here cannot be switched on, and is switched off
    /// again if it was already on when the answer changed. That is what keeps
    /// a menu from opening over the title screen and from staying open when
    /// the world it was opened in goes away.
    fn is_permitted(&self, _game: &GameContext) -> bool {
        true
    }

    /// Keys the module wants delivered while it is switched on.
    ///
    /// Only keybinds are watched otherwise, which is the right default: a
    /// client has no business sampling the whole keyboard. A module that is
    /// itself an interface — a menu — needs the keys it navigates with, and
    /// only for as long as it is open, which is what this expresses.
    fn watched_keys(&self) -> &'static [Key] {
        &[]
    }

    /// Called when the module is switched on.
    fn on_enable(&mut self, _cx: &mut ClientContext<'_>) {}

    /// Called when the module is switched off, including at shutdown.
    fn on_disable(&mut self, _cx: &mut ClientContext<'_>) {}

    /// A short suffix for the on-screen module list, such as a mode name.
    fn status(&self) -> Option<String> {
        None
    }

    /// Declares which events this module handles.
    ///
    /// Called once, at registration. Excluded from the vtable by the `Sized`
    /// bound, which is what lets `Module` stay object-safe while still having
    /// a per-type subscription hook.
    fn subscribe(_subscriptions: &mut Subscriptions<'_, Self>)
    where
        Self: Sized,
    {
    }
}

/// The keybind every module gets, added by the registry rather than declared
/// by each module.
pub const KEYBIND_SETTING: &str = "keybind";

/// Adds the standard keybind setting to a freshly registered module.
pub(crate) fn install_keybind(
    settings: &mut SettingGroup,
    info: &ModuleInfo,
) -> Handle<kind::Bind> {
    settings.add_bind(
        KEYBIND_SETTING,
        "Keybind",
        "Key that switches this module on and off.",
        Binding::toggle(info.default_key),
    )
}

#[cfg(test)]
mod tests {
    use violence_core::version::VersionRange;
    use violence_symbols::catalogue::func;

    use super::*;

    struct Bare {
        settings: SettingGroup,
        compatibility: VersionRequirement,
        required: &'static [SymbolId],
        routes: &'static [&'static [SymbolId]],
    }

    const INFO: ModuleInfo =
        ModuleInfo::new("bare", "Bare", "A module with nothing in it", Category::Utility);

    impl Module for Bare {
        fn info(&self) -> &ModuleInfo {
            &INFO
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

        fn alternative_symbols(&self) -> &'static [&'static [SymbolId]] {
            self.routes
        }
    }

    fn bare(compatibility: VersionRequirement, required: &'static [SymbolId]) -> Bare {
        Bare { settings: SettingGroup::new(), compatibility, required, routes: &[] }
    }

    fn bare_with_routes(routes: &'static [&'static [SymbolId]]) -> Bare {
        Bare {
            settings: SettingGroup::new(),
            compatibility: VersionRequirement::any(),
            required: &[],
            routes,
        }
    }

    const NEEDS_ATTACK: &[SymbolId] = &[func::GAME_MODE_TICK.id()];
    const NEEDS_THE_LEVEL: &[SymbolId] = &[func::LEVEL_TICK.id()];

    /// A route that asks for nothing, and so is whole on every build.
    const NEEDS_NOTHING: &[SymbolId] = &[];

    #[test]
    fn a_module_with_no_requirements_is_available() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        let module = bare(VersionRequirement::any(), &[]);

        assert_eq!(Availability::evaluate(&module, &symbols), Availability::Available);
    }

    #[test]
    fn a_module_needing_an_unresolved_symbol_is_held_back() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        let module = bare(VersionRequirement::any(), NEEDS_ATTACK);

        let availability = Availability::evaluate(&module, &symbols);
        assert_eq!(
            availability,
            Availability::MissingSymbols(vec![func::GAME_MODE_TICK.id()])
        );
        assert!(!availability.is_available());
        assert!(availability.to_string().contains("GameMode::tick"));
    }

    #[test]
    fn version_is_checked_before_symbols() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        let module = bare(
            VersionRequirement::at_least(Version::release(1, 21, 60)),
            NEEDS_ATTACK,
        );

        assert!(matches!(
            Availability::evaluate(&module, &symbols),
            Availability::UnsupportedVersion { .. }
        ));
    }

    #[test]
    fn a_supported_version_passes_the_range_check() {
        let symbols = SymbolTable::empty(Version::new(1, 21, 50, 7));
        let module = bare(
            VersionRequirement::only(Version::release(1, 21, 50))
                .or(VersionRange::from(Version::release(1, 21, 70))),
            &[],
        );

        assert!(Availability::evaluate(&module, &symbols).is_available());
    }

    #[test]
    fn one_whole_route_keeps_the_module_available() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        // The first route is short of a symbol and the second is not, which is
        // the whole reason for declaring two.
        let module = bare_with_routes(&[NEEDS_ATTACK, NEEDS_NOTHING]);

        assert_eq!(Availability::evaluate(&module, &symbols), Availability::Available);
    }

    #[test]
    fn with_every_route_broken_each_shortfall_is_named() {
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        let module = bare_with_routes(&[NEEDS_ATTACK, NEEDS_THE_LEVEL]);

        let availability = Availability::evaluate(&module, &symbols);
        assert_eq!(
            availability,
            Availability::NoRoute(vec![
                vec![func::GAME_MODE_TICK.id()],
                vec![func::LEVEL_TICK.id()],
            ])
        );

        // Both are reported, because which route came closest is what someone
        // fixing a profile needs to see.
        let reason = availability.to_string();
        assert!(reason.contains("GameMode::tick"), "{reason}");
        assert!(reason.contains("Level::tick"), "{reason}");
    }

    #[test]
    fn the_registry_supplies_a_keybind_setting() {
        let mut settings = SettingGroup::new();
        install_keybind(&mut settings, &INFO.bound_to(Key::F5));

        let setting = settings.find(KEYBIND_SETTING).expect("keybind was installed");
        assert_eq!(setting.value().display(), "F5");
    }

    #[test]
    fn categories_all_have_names() {
        for category in Category::ALL {
            assert!(!category.name().is_empty());
        }
    }
}
