//! The client's handle on the running game.
//!
//! [`GameContext`] owns the two things every other question is answered from:
//! the loaded image and the symbol table resolved for it. It also holds the
//! pointers that only exist at runtime — the `ClientInstance` in particular,
//! which no signature can find because it is allocated, not linked.
//!
//! Those runtime pointers are published by hooks running on game threads and
//! read by modules running on the same threads, so they are stored as atomics
//! rather than behind a lock: a hook must never block the game.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use violence_core::version::Version;
use violence_memory::{Address, Image, VirtualTable};
use violence_symbols::catalogue::{field, vidx};
use violence_symbols::{SymbolTable, VirtualSymbol};

use crate::actor::Actor;
use crate::gui::{ChatError, GuiData};

/// Everything the client knows about the process it is inside.
#[derive(Debug)]
pub struct GameContext {
    image: Image,
    symbols: SymbolTable,
    client_instance: AtomicUsize,
    local_player: AtomicUsize,
    menu_permitted: AtomicBool,
}

impl GameContext {
    pub fn new(image: Image, symbols: SymbolTable) -> Self {
        Self {
            image,
            symbols,
            client_instance: AtomicUsize::new(0),
            local_player: AtomicUsize::new(0),
            // Permitted until a screen says otherwise. The client can only
            // learn what screen it is on by reading per-build field offsets,
            // and starting from "no" means a build whose offsets are missing
            // has a menu that never opens.
            menu_permitted: AtomicBool::new(true),
        }
    }

    pub fn image(&self) -> &Image {
        &self.image
    }

    pub fn symbols(&self) -> &SymbolTable {
        &self.symbols
    }

    pub fn version(&self) -> Version {
        self.symbols.game_version()
    }

    /// Records the `ClientInstance` a hook was handed.
    ///
    /// Called from a game thread on every tick; storing the same value twice
    /// is the normal case and costs one relaxed store.
    pub fn publish_client_instance(&self, address: Address) {
        self.client_instance.store(address.get(), Ordering::Relaxed);
    }

    /// Forgets the `ClientInstance`, on leaving a world or shutting down.
    pub fn clear_client_instance(&self) {
        self.client_instance.store(0, Ordering::Relaxed);
    }

    /// The current `ClientInstance`, if a hook has seen one.
    pub fn client_instance(&self) -> Option<ClientInstance<'_>> {
        let address = Address::new(self.client_instance.load(Ordering::Relaxed));
        (!address.is_null()).then(|| ClientInstance::new(address, &self.symbols))
    }

    /// Records the player a hook was handed.
    ///
    /// On modern builds the player is reached through `GameMode`, which every
    /// tick hook already has, rather than through `ClientInstance`.
    pub fn publish_local_player(&self, address: Address) {
        self.local_player.store(address.get(), Ordering::Relaxed);
    }

    pub fn clear_local_player(&self) {
        self.local_player.store(0, Ordering::Relaxed);
    }

    /// The player the user is controlling, if there is a world loaded.
    ///
    /// Prefers whatever a hook last saw, falling back to walking the
    /// `ClientInstance` on builds where that field is known.
    pub fn local_player(&self) -> Option<Actor<'_>> {
        let published = Address::new(self.local_player.load(Ordering::Relaxed));
        if !published.is_null() {
            return Some(Actor::new(published, &self.symbols));
        }

        self.client_instance()?.local_player()
    }

    /// Wraps an arbitrary address as an entity.
    pub fn actor(&self, address: Address) -> Actor<'_> {
        Actor::new(address, &self.symbols)
    }

    /// The GUI state, if a hook has seen a `ClientInstance`.
    pub fn gui_data(&self) -> Option<GuiData<'_>> {
        self.client_instance()?.gui_data()
    }

    /// Writes a message into the local chat log.
    ///
    /// This is the whole of what a module needs to say something to the user,
    /// and it deliberately hides both the pointer walk and the fact that a
    /// game function is being called.
    ///
    /// # Safety
    ///
    /// Must be called on a game thread — see
    /// [`GuiData::display_client_message`], whose contract this inherits.
    pub unsafe fn chat(&self, text: &str) -> Result<(), ChatError> {
        let gui = self.gui_data().ok_or(ChatError::NotAvailable)?;

        // SAFETY: delegated to this method's own contract. The `GuiData` came
        // from a `ClientInstance` a hook published, so it is live.
        unsafe { gui.display_client_message(text) }
    }

    /// Whether there is a world loaded and a player in it.
    pub fn is_in_game(&self) -> bool {
        self.local_player().is_some_and(|player| !player.is_null())
    }

    /// Says whether the screen the game is showing permits the client's menu.
    pub fn publish_menu_permitted(&self, permitted: bool) {
        self.menu_permitted.store(permitted, Ordering::Relaxed);
    }

    /// Whether the current screen permits the client's menu.
    ///
    /// True until a screen that forbids it has actually been identified, so a
    /// build where the screen cannot be read at all keeps the menu it had.
    pub fn menu_is_permitted(&self) -> bool {
        self.menu_permitted.load(Ordering::Relaxed)
    }
}

/// A borrowed view over the game's per-client state.
#[derive(Debug, Clone, Copy)]
pub struct ClientInstance<'a> {
    address: Address,
    symbols: &'a SymbolTable,
}

impl<'a> ClientInstance<'a> {
    pub fn new(address: Address, symbols: &'a SymbolTable) -> Self {
        Self { address, symbols }
    }

    pub fn address(self) -> Address {
        self.address
    }

    /// The player this client controls.
    pub fn local_player(self) -> Option<Actor<'a>> {
        let address = self.pointer_field(field::CLIENT_INSTANCE_LOCAL_PLAYER)?;
        (!address.is_null()).then(|| Actor::new(address, self.symbols))
    }

    /// The `MinecraftGame` that owns this client.
    pub fn minecraft_game(self) -> Option<Address> {
        self.pointer_field(field::CLIENT_INSTANCE_MINECRAFT_GAME)
    }

    /// The level renderer, which is where camera state lives.
    pub fn level_renderer(self) -> Option<Address> {
        self.pointer_field(field::CLIENT_INSTANCE_LEVEL_RENDERER)
    }

    /// The GUI state, which owns the chat log.
    /// Takes the cursor back from the world, so it can be pointed at things.
    ///
    /// The game locks the cursor to the centre of the screen while a world is
    /// being played, which is what makes looking around work and what makes
    /// clicking a menu impossible. Releasing hands it back; grabbing takes it
    /// again.
    ///
    /// # Safety
    /// Must run on a game thread, on a live `ClientInstance`.
    pub unsafe fn release_mouse(self) -> bool {
        // SAFETY: delegated to this method's own contract.
        unsafe { self.call_void(vidx::CLIENT_INSTANCE_RELEASE_MOUSE) }
    }

    /// Gives the cursor back to the world.
    ///
    /// # Safety
    /// As [`Self::release_mouse`].
    pub unsafe fn grab_mouse(self) -> bool {
        // SAFETY: delegated to this method's own contract.
        unsafe { self.call_void(vidx::CLIENT_INSTANCE_GRAB_MOUSE) }
    }

    /// Calls a virtual method that takes nothing and returns nothing.
    ///
    /// # Safety
    /// The slot must hold a method of exactly that shape.
    unsafe fn call_void(self, symbol: VirtualSymbol) -> bool {
        if self.address.is_null() {
            return false;
        }

        let Some(index) = self.symbols.virtual_index(symbol) else {
            return false;
        };

        // SAFETY: a `ClientInstance` is polymorphic, so its first field is its
        // table, and the index came from a profile describing this build.
        let entry = unsafe { VirtualTable::of(self.address).entry(index) };
        if entry.is_null() {
            return false;
        }

        // SAFETY: delegated to this method's own contract. A member function
        // taking only `this` is the `system` convention with one argument.
        unsafe {
            let call: unsafe extern "system" fn(*mut core::ffi::c_void) =
                core::mem::transmute(entry.get());
            call(self.address.as_mut_ptr());
        }

        true
    }

    pub fn gui_data(self) -> Option<GuiData<'a>> {
        let address = self.pointer_field(field::CLIENT_INSTANCE_GUI_DATA)?;
        (!address.is_null()).then(|| GuiData::new(address, self.symbols))
    }

    fn pointer_field(self, symbol: violence_symbols::FieldSymbol) -> Option<Address> {
        if self.address.is_null() {
            return None;
        }

        let offset = self.symbols.field(symbol)?;

        // SAFETY: the address is a live `ClientInstance` per this type's
        // contract, and the offset describes this build's layout.
        Some(unsafe { self.address.field(offset).deref() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> GameContext {
        let image = Image::main().expect("the test executable is a loaded PE");
        let symbols = SymbolTable::empty(Version::release(1, 21, 50));
        GameContext::new(image, symbols)
    }

    #[test]
    fn there_is_no_client_instance_until_a_hook_publishes_one() {
        let context = context();

        assert!(context.client_instance().is_none());
        assert!(context.local_player().is_none());
        assert!(!context.is_in_game());
    }

    #[test]
    fn publishing_and_clearing_round_trip() {
        let context = context();
        let address = Address::new(0x1234);

        context.publish_client_instance(address);
        assert_eq!(context.client_instance().map(ClientInstance::address), Some(address));

        context.clear_client_instance();
        assert!(context.client_instance().is_none());
    }

    #[test]
    fn publishing_null_is_the_same_as_clearing() {
        let context = context();

        context.publish_client_instance(Address::NULL);
        assert!(context.client_instance().is_none());
    }

    #[test]
    fn a_published_player_is_used_before_the_client_instance() {
        let context = context();
        assert!(context.local_player().is_none());

        let player = Address::new(0x5678);
        context.publish_local_player(player);
        assert_eq!(context.local_player().map(Actor::address), Some(player));
        assert!(context.is_in_game());

        context.clear_local_player();
        assert!(context.local_player().is_none());
    }

    #[test]
    fn fields_that_did_not_resolve_are_not_guessed() {
        let context = context();
        context.publish_client_instance(Address::new(0x1234));

        // With no profile the offsets are unknown, so nothing is dereferenced
        // and the bogus address above is never touched.
        let instance = context.client_instance().unwrap();
        assert!(instance.local_player().is_none());
        assert!(instance.minecraft_game().is_none());
    }
}
