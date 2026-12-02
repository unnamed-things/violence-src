//! What a module is handed when something happens.
//!
//! The context carries the frame's borrowed state — the game, the renderer —
//! and a queue for actions a module cannot take directly.
//!
//! That queue is not ceremony. A handler runs while the registry is iterating
//! its own modules, so a module that switched another one off mid-dispatch
//! would be mutating the collection being walked. Queuing the request and
//! applying it once dispatch finishes makes the ordering explicit and the
//! borrow checker's objection go away for the right reason.

use violence_core::setting::SettingValue;
use violence_sdk::render::Renderer;
use violence_sdk::GameContext;
use violence_symbols::SymbolTable;

use crate::registry::ModuleSummary;

/// An action a module asked for, to be carried out after dispatch.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Switch a module on or off by identifier.
    SetEnabled { module: String, enabled: bool },
    /// Flip a module by identifier.
    Toggle { module: String },
    /// Write one setting of one module, addressed by its stable key.
    SetSetting { module: String, key: String, value: SettingValue },
    /// Show a message in the local chat log.
    Chat(String),
    /// Write the current configuration to disk now.
    ///
    /// Rarely needed: the client notices changes on its own and writes them
    /// out shortly after they stop. This is for the cases that cannot wait —
    /// anything about to take the process down with it.
    SaveConfig,
}

/// Actions requested during dispatch, drained by the registry afterwards.
#[derive(Debug, Clone, Default)]
pub struct CommandQueue {
    commands: Vec<Command>,
}

impl CommandQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, command: Command) {
        self.commands.push(command);
    }

    pub fn len(&self) -> usize {
        self.commands.len()
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Takes everything queued so far, leaving the queue empty.
    pub fn drain(&mut self) -> Vec<Command> {
        core::mem::take(&mut self.commands)
    }
}

/// The frame's state, as a module sees it.
pub struct ClientContext<'a> {
    game: &'a GameContext,
    renderer: &'a mut dyn Renderer,
    commands: &'a mut CommandQueue,
    modules: &'a [ModuleSummary],
}

impl<'a> ClientContext<'a> {
    pub fn new(
        game: &'a GameContext,
        renderer: &'a mut dyn Renderer,
        commands: &'a mut CommandQueue,
        modules: &'a [ModuleSummary],
    ) -> Self {
        Self { game, renderer, commands, modules }
    }

    /// The running game.
    pub fn game(&self) -> &'a GameContext {
        self.game
    }

    /// The symbols resolved for this build.
    pub fn symbols(&self) -> &'a SymbolTable {
        self.game.symbols()
    }

    /// The drawing surface.
    ///
    /// Outside a render pass this is a renderer that draws nothing, so a
    /// module never has to ask whether drawing is possible right now.
    pub fn renderer(&mut self) -> &mut dyn Renderer {
        self.renderer
    }

    /// Every module the client has, in registration order.
    ///
    /// A snapshot, not the registry: a module runs *during* the registry's own
    /// iteration and so cannot borrow it. This is what a menu draws from, and
    /// it is deliberately read-only — changing a module still goes through the
    /// command queue, which is the one path that stays correct mid-dispatch.
    pub fn modules(&self) -> &'a [ModuleSummary] {
        self.modules
    }

    /// Asks for a module to be switched on or off once dispatch finishes.
    pub fn set_module_enabled(&mut self, module: impl Into<String>, enabled: bool) {
        self.commands.push(Command::SetEnabled { module: module.into(), enabled });
    }

    /// Asks for a module to be flipped once dispatch finishes.
    pub fn toggle_module(&mut self, module: impl Into<String>) {
        self.commands.push(Command::Toggle { module: module.into() });
    }

    /// Asks for one setting of one module to be written once dispatch
    /// finishes.
    pub fn set_setting(
        &mut self,
        module: impl Into<String>,
        key: impl Into<String>,
        value: SettingValue,
    ) {
        self.commands.push(Command::SetSetting {
            module: module.into(),
            key: key.into(),
            value,
        });
    }

    /// Shows a message in the local chat log.
    pub fn chat(&mut self, message: impl Into<String>) {
        self.commands.push(Command::Chat(message.into()));
    }

    /// Asks for the configuration to be written out.
    pub fn save_config(&mut self) {
        self.commands.push(Command::SaveConfig);
    }
}

impl core::fmt::Debug for ClientContext<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ClientContext")
            .field("version", &self.game.version())
            .field("in_game", &self.game.is_in_game())
            .field("queued", &self.commands.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use violence_core::version::Version;
    use violence_memory::Image;
    use violence_sdk::render::NullRenderer;
    use violence_sdk::GameContext;

    use super::*;

    fn game() -> GameContext {
        let image = Image::main().expect("the test executable is a loaded PE");
        GameContext::new(image, SymbolTable::empty(Version::release(1, 21, 50)))
    }

    #[test]
    fn requests_are_queued_rather_than_applied() {
        let game = game();
        let mut renderer = NullRenderer::default();
        let mut commands = CommandQueue::new();

        let mut context = ClientContext::new(&game, &mut renderer, &mut commands, &[]);
        context.toggle_module("zoom");
        context.chat("hello");

        assert_eq!(commands.len(), 2);
        assert_eq!(
            commands.drain(),
            [Command::Toggle { module: "zoom".to_owned() }, Command::Chat("hello".to_owned())]
        );
        assert!(commands.is_empty());
    }

    #[test]
    fn drain_leaves_the_queue_reusable() {
        let mut commands = CommandQueue::new();
        commands.push(Command::SaveConfig);

        assert_eq!(commands.drain().len(), 1);
        assert!(commands.drain().is_empty());

        commands.push(Command::SaveConfig);
        assert_eq!(commands.len(), 1);
    }
}
