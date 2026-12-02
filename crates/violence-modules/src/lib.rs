//! The modules the client ships with.
//!
//! Each one is a worked example of a different shape:
//!
//! * [`Watermark`] — screen only, no game symbols, works on every build.
//! * [`Coordinates`] — reads the game, declares the field offsets it needs,
//!   and is switched off automatically where they did not resolve.
//! * [`ModuleList`] — watches the client itself, stays subscribed while off,
//!   and acts on other modules through queued commands.
//! * [`ClickGui`] — an interface in its own right: it claims the keys it
//!   navigates with, reads the client's own module directory, and changes
//!   other modules through the command queue rather than by reaching for a
//!   registry it could not borrow.
//!
//! Adding a module means writing it here and adding a line to [`register_all`].

pub mod clickgui;
pub mod coordinates;
pub mod module_list;
pub mod notifications;
pub mod watermark;

pub use clickgui::ClickGui;
pub use coordinates::Coordinates;
pub use module_list::ModuleList;
pub use notifications::Notifications;
pub use watermark::Watermark;

use violence_framework::ModuleRegistry;

/// Puts every shipped module into a registry.
///
/// Order decides nothing except the order the menu lists them in; event order
/// is set per subscription with a [`Priority`](violence_framework::Priority).
pub fn register_all(registry: &mut ModuleRegistry) {
    registry.register(Watermark::new());
    registry.register(ModuleList::new());
    registry.register(Coordinates::new());
    registry.register(Notifications::new());
    registry.register(ClickGui::new());
}

#[cfg(test)]
mod tests {
    use violence_core::version::Version;
    use violence_symbols::SymbolTable;

    use super::*;

    #[test]
    fn every_module_registers_without_conflict() {
        let mut registry = ModuleRegistry::new();
        register_all(&mut registry);

        assert_eq!(registry.len(), 5);
        assert!(registry.find("watermark").is_some());
        assert!(registry.find("coordinates").is_some());
        assert!(registry.find("notifications").is_some());
        assert!(registry.find("clickgui").is_some());
    }

    #[test]
    fn identifiers_are_unique_and_stable() {
        let mut registry = ModuleRegistry::new();
        register_all(&mut registry);

        let mut identifiers: Vec<&str> =
            registry.handles().map(|handle| registry.info(handle).id).collect();
        let total = identifiers.len();

        identifiers.sort_unstable();
        identifiers.dedup();
        assert_eq!(identifiers.len(), total);
    }

    #[test]
    fn without_a_profile_only_the_screen_only_modules_are_available() {
        let mut registry = ModuleRegistry::new();
        register_all(&mut registry);
        registry.evaluate_availability(&SymbolTable::empty(Version::release(1, 21, 50)));

        let watermark = registry.find("watermark").unwrap();
        let coordinates = registry.find("coordinates").unwrap();

        assert!(registry.availability(watermark).is_available());
        assert!(
            !registry.availability(coordinates).is_available(),
            "it needs field offsets nothing has resolved"
        );
    }
}
