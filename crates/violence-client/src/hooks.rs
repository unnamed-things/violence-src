//! Where the client attaches to the game.
//!
//! A hook runs on a game thread, inside a call the game is in the middle of
//! making. That imposes three rules, and every entry point here follows them:
//!
//!   * **Never panic outward.** Unwinding across the FFI boundary is undefined
//!     behaviour, so each entry point catches its own panics and carries on.
//!   * **Never block.** The client is behind a mutex; a hook takes it with
//!     `try_lock` and skips the frame if something else has it. A dropped tick
//!     is invisible, a stalled game thread is not.
//!   * **Let the game go first.** The original is called before the client
//!     looks at anything, so the state observed is the state the game just
//!     finished producing.
//!
//! Which hooks can be installed depends on what resolved for this build, so
//! [`install`] reports what it managed rather than assuming.

use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::panic::{catch_unwind, AssertUnwindSafe};

use violence_core::input::{Key, KeyState};
use violence_core::{info, warn};
use violence_memory::{Address, Detour, VirtualHook, VirtualTable};
use violence_symbols::catalogue::{func, global, vidx};

use violence_framework::MouseAction;

use crate::client::Client;

const TARGET: &str = "hooks";

/// `void Actor::baseTick(Actor* this)`.
///
/// On x86-64 Windows a member function takes `this` in `rcx`, which is what
/// the `system` convention passes a first argument in, so no special calling
/// convention is needed.
type ActorTick = unsafe extern "system" fn(*mut c_void);

/// The trampoline back into the player's own per-tick update.
static ACTOR_BASE_TICK: AtomicUsize = AtomicUsize::new(0);

/// How many ticks the game has delivered.
///
/// Counted rather than flagged on purpose. `GameMode` only exists while a
/// world is loaded, so a hook that is installed is not the same thing as a
/// hook that is running: in the menu this stops advancing, and the timer has
/// to take over again or the client stops receiving ticks altogether.
static TICKS_DELIVERED: AtomicU64 = AtomicU64::new(0);

/// Whether the hook is in place at all.
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// How many ticks the game has delivered so far.
pub(crate) fn ticks_delivered() -> u64 {
    TICKS_DELIVERED.load(Ordering::Relaxed)
}

/// Whether a tick hook is installed, whether or not it is currently firing.
pub(crate) fn is_installed() -> bool {
    INSTALLED.load(Ordering::Relaxed)
}

/// The detour that stands in for the player's per-tick update.
///
/// # Safety
/// Installed only over a function with this exact signature.
unsafe extern "system" fn actor_tick(actor: *mut c_void) {
    let original = ACTOR_BASE_TICK.load(Ordering::Relaxed);
    if original != 0 {
        // SAFETY: the trampoline was produced for this exact signature, and
        // the argument is passed through untouched.
        unsafe { core::mem::transmute::<usize, ActorTick>(original)(actor) };
    }

    let previous = TICKS_DELIVERED.fetch_add(1, Ordering::Relaxed);

    // A panic here would unwind into game code, which is undefined behaviour.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // Says once, and unambiguously, that the hook is live. Without it,
        // "installed" and "actually being called" look identical in the log,
        // and they are very much not the same thing.
        if previous == 0 {
            info!(TARGET, "first player tick received; this = {}", Address::from_ptr(actor));
        }

        crate::with_client(|client| client.on_player_tick(Address::from_ptr(actor)));
    }));
}

/// `bool GameMode::destroyBlock(GameMode* this, BlockPos const*, uint8_t face)`.
///
/// Returns `u8` rather than `bool`: the game is free to return any non-zero
/// value for true, and materialising one of those as a Rust `bool` would be
/// undefined behaviour.
type GameModeDestroyBlock = unsafe extern "system" fn(*mut c_void, *const c_void, u8) -> u8;

/// The trampoline back into the game's own `GameMode::destroyBlock`.
static GAME_MODE_DESTROY_BLOCK: AtomicUsize = AtomicUsize::new(0);

/// How many blocks have been broken through the hook.
static BLOCKS_DESTROYED: AtomicU64 = AtomicU64::new(0);

/// Observes block breaking.
///
/// Presently earns its place as a control: it is triggered on demand, so it
/// distinguishes "hooking does not work here" from "that particular function
/// is not being called", which the log otherwise cannot tell apart.
///
/// # Safety
/// Installed only over a function with this exact signature.
unsafe extern "system" fn game_mode_destroy_block(
    game_mode: *mut c_void,
    position: *const c_void,
    face: u8,
) -> u8 {
    let original = GAME_MODE_DESTROY_BLOCK.load(Ordering::Relaxed);
    if original == 0 {
        return 0;
    }

    // SAFETY: the trampoline was produced for this exact signature, and every
    // argument is passed through untouched.
    let result = unsafe {
        core::mem::transmute::<usize, GameModeDestroyBlock>(original)(game_mode, position, face)
    };

    let previous = BLOCKS_DESTROYED.fetch_add(1, Ordering::Relaxed);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let game_mode = Address::from_ptr(game_mode);

        crate::with_client(|client| {
            // The first live `GameMode` is worth interrogating: which class it
            // really is, and what can be reached through it.
            if previous == 0 {
                info!(TARGET, "first GameMode::destroyBlock received; this = {game_mode}");
                client.report_game_mode_class(game_mode);
            }

            client.observe_game_mode(game_mode);
        });
    }));

    result
}

/// `void Keyboard::feed(int key, int state)`.
///
/// Two integers in registers and nothing returned. The key is a Win32
/// virtual-key code, which is the same alphabet the client's keybinds are
/// written in, so nothing has to be translated.
type KeyboardFeed = unsafe extern "system" fn(i32, i32);

/// The trampoline back into the game's own keyboard feed.
static KEYBOARD_FEED: AtomicUsize = AtomicUsize::new(0);

/// How many key transitions the game has handed over.
static KEYS_DELIVERED: AtomicU64 = AtomicU64::new(0);

/// Takes a key before the game records it.
///
/// This is where a key can genuinely be *taken*: the game keeps its keyboard
/// state in a table this call writes, so a transition never forwarded is a
/// transition the game does not know about. That is what stops the arrow keys
/// driving a menu from also steering the player.
///
/// # Safety
/// Installed only over a function with this exact signature.
unsafe extern "system" fn keyboard_feed(key: i32, state: i32) {
    let claimed = catch_unwind(AssertUnwindSafe(|| {
        let previous = KEYS_DELIVERED.fetch_add(1, Ordering::Relaxed);
        if previous == 0 {
            info!(TARGET, "the game's keyboard is being read; first key {key}");
        }

        let Ok(code) = u16::try_from(key) else {
            return false;
        };

        let key = Key::from_code(code);
        let repeated = state != 0 && crate::driver::is_held(key);
        let claimed = crate::driver::deliver_key(key, KeyState::from_down(state != 0));
        if repeated {
            return crate::driver::deliver_repeat(key) || claimed;
        }
        if state != 0 {
            if let Some(character) = crate::input::translate_key(key) {
                let _ = crate::driver::deliver_text(character);
            }
        }
        claimed
    }))
    .unwrap_or(false);

    if claimed { return; }

    let original = KEYBOARD_FEED.load(Ordering::Relaxed);
    if original == 0 {
        return;
    }

    // SAFETY: the trampoline was produced for this exact signature, and both
    // arguments are passed through untouched.
    unsafe { core::mem::transmute::<usize, KeyboardFeed>(original)(key, state) };
}

/// Hooks the game's keyboard feed.
///
/// The client's first choice for reading keys, and the reason is a fact about
/// packaged apps rather than a preference: their window messages do not
/// reliably reach a subclassed window procedure, so the obvious route reads
/// nothing while the game is focused. The game's own feed is read by the game
/// itself, so it cannot miss what the game receives.
fn install_keyboard(client: &mut Client) -> bool {
    let Some(target) = client.game().symbols().function(func::KEYBOARD_FEED) else {
        info!(TARGET, "Keyboard::feed did not resolve; falling back to the window");
        return false;
    };

    // SAFETY: `target` is the first byte of `Keyboard::feed`, identified by
    // the key-state table it writes and by having exactly one caller in the
    // platform input layer. The detour takes the same two register arguments
    // and returns nothing.
    let replacement: KeyboardFeed = keyboard_feed;
    let detour = unsafe {
        Detour::attach(
            "Keyboard::feed",
            target,
            Address::new(replacement as *const () as usize),
        )
    };

    match detour {
        Ok(detour) => {
            KEYBOARD_FEED.store(detour.trampoline().get(), Ordering::Relaxed);
            info!(TARGET, "Keyboard::feed hooked at {target}");
            client.hooks_mut().adopt(Box::new(detour));
            crate::input::keys_come_from_the_game();
            true
        }
        Err(reason) => {
            warn!(TARGET, "could not hook Keyboard::feed: {reason}");
            false
        }
    }
}

/// `void MouseDevice::feed(MouseDevice*, char button, char state, short x,
/// short y, short dx, short dy, char)`.
///
/// Eight arguments, four of them on the stack, which is what the `system`
/// convention does with them.
type MouseFeed =
    unsafe extern "system" fn(*mut c_void, i8, i8, i16, i16, i16, i16, i8) -> ();

/// The trampoline back into the game's own mouse feed.
static MOUSE_FEED: AtomicUsize = AtomicUsize::new(0);

/// The button identifier the game uses for a plain cursor move.
const MOUSE_MOVE: i8 = 0;

/// The one it uses for the wheel.
const MOUSE_WHEEL: i8 = 4;

/// Takes a mouse event before the game sees it.
///
/// The same bargain as the keyboard: what is not forwarded did not happen as
/// far as the game is concerned, which is what lets a menu take a click
/// without the player also swinging at whatever is behind it.
///
/// # Safety
/// Installed only over a function with this exact signature.
#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn mouse_feed(
    device: *mut c_void,
    button: i8,
    state: i8,
    x: i16,
    y: i16,
    dx: i16,
    dy: i16,
    extra: i8,
) {
    let claimed = catch_unwind(AssertUnwindSafe(|| {
        let action = match button {
            MOUSE_MOVE => MouseAction::Moved,
            MOUSE_WHEEL => MouseAction::Wheel { steps: i32::from(state) },
            other => MouseAction::Button {
                button: mouse_button(other),
                state: KeyState::from_down(state != 0),
            },
        };

        crate::with_client_soon(|client| client.mouse(f32::from(x), f32::from(y), action))
            .unwrap_or_else(violence_core::capture::is_active)
    }))
    .unwrap_or(false);

    if claimed {
        // Do not let a press through while a menu owns the pointer, but do
        // deliver releases. The latter is harmless when the game never saw
        // the press and essential when an attack or block break began just
        // before the menu opened: suppressing the release would leave that
        // game action stuck down. dll-oss solves the same edge case by
        // injecting release packets when its GUI opens.
        let is_button_release = button != MOUSE_MOVE && button != MOUSE_WHEEL && state == 0;
        if is_button_release {
            let original = MOUSE_FEED.load(Ordering::Relaxed);
            if original != 0 {
                // SAFETY: this is the detour trampoline with its original,
                // unchanged argument list.
                unsafe {
                    core::mem::transmute::<usize, MouseFeed>(original)(
                        device, button, state, x, y, dx, dy, extra,
                    );
                }
            }
        }
        return;
    }

    let original = MOUSE_FEED.load(Ordering::Relaxed);
    if original == 0 {
        return;
    }

    // SAFETY: the trampoline was produced for this exact signature, and every
    // argument is passed through untouched.
    unsafe {
        core::mem::transmute::<usize, MouseFeed>(original)(
            device, button, state, x, y, dx, dy, extra,
        );
    }
}

/// The key a game mouse-button identifier stands for.
///
/// Mouse buttons live in the same numbering as keys on Windows, so a keybind
/// can sit on one without anything having to know the difference — which is
/// why this returns a `Key` rather than a mouse-shaped type of its own.
const fn mouse_button(identifier: i8) -> Key {
    match identifier {
        1 => Key::MOUSE_LEFT,
        2 => Key::MOUSE_RIGHT,
        3 => Key::MOUSE_MIDDLE,
        _ => Key::NONE,
    }
}

/// Hooks the game's mouse feed.
fn install_mouse(client: &mut Client) -> bool {
    let Some(target) = client.game().symbols().function(func::MOUSE_DEVICE_FEED) else {
        info!(TARGET, "MouseDevice::feed did not resolve; the menu cannot be clicked");
        return false;
    };

    // SAFETY: `target` is the first byte of `MouseDevice::feed`, identified by
    // the eight arguments it unpacks. The detour takes the same ones.
    let replacement: MouseFeed = mouse_feed;
    let detour = unsafe {
        Detour::attach("MouseDevice::feed", target, Address::new(replacement as *const () as usize))
    };

    match detour {
        Ok(detour) => {
            MOUSE_FEED.store(detour.trampoline().get(), Ordering::Relaxed);
            info!(TARGET, "MouseDevice::feed hooked at {target}");
            client.hooks_mut().adopt(Box::new(detour));
            true
        }
        Err(reason) => {
            warn!(TARGET, "could not hook MouseDevice::feed: {reason}");
            false
        }
    }
}

/// `void ScreenView::setupAndRender(ScreenView* this, MinecraftUIRenderContext*)`.
///
/// Two pointer arguments, both in registers, and nothing returned.
type ScreenViewSetupAndRender = unsafe extern "system" fn(*mut c_void, *mut c_void);

/// The trampoline back into the game's own screen rendering.
static SCREEN_VIEW_SETUP_AND_RENDER: AtomicUsize = AtomicUsize::new(0);

/// How many frames the game has offered the client to draw on.
static FRAMES_DELIVERED: AtomicU64 = AtomicU64::new(0);

/// Whether the render hook is in place and has actually fired.
///
/// Both halves matter to the caller. The timer keeps firing render events
/// while nothing is drawing, so that module state moves along; it has to stop
/// the moment the game takes over, or every module runs twice a frame.
static RENDERING: AtomicBool = AtomicBool::new(false);

/// Whether the game is driving the client's drawing.
pub(crate) fn is_rendering() -> bool {
    RENDERING.load(Ordering::Relaxed)
}

/// How many frames the render hook has delivered.
pub(crate) fn frames_delivered() -> u64 {
    FRAMES_DELIVERED.load(Ordering::Relaxed)
}

/// Draws the client's own interface on top of the screen the game just drew.
///
/// The order is the same as every other hook here, and for this one it is not
/// merely tidy: the name of the function is literal, so the screen is *set up*
/// during the call and drawing before it would target a context that has not
/// been configured yet. On the way out everything is in place, and the
/// client's output lands above the screen's own — which is where a heads-up
/// display belongs.
///
/// # Safety
/// Installed only over a function with this exact signature.
unsafe extern "system" fn screen_view_setup_and_render(view: *mut c_void, context: *mut c_void) {
    let original = SCREEN_VIEW_SETUP_AND_RENDER.load(Ordering::Relaxed);
    if original != 0 {
        // SAFETY: the trampoline was produced for this exact signature, and
        // both arguments are passed through untouched.
        unsafe {
            core::mem::transmute::<usize, ScreenViewSetupAndRender>(original)(view, context);
        }
    }

    let previous = FRAMES_DELIVERED.fetch_add(1, Ordering::Relaxed);

    // A panic here would unwind into game code, which is undefined behaviour.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // Said once. "Installed" and "being called with a real context" are
        // different things, and only the second one puts anything on screen.
        if previous == 0 {
            RENDERING.store(true, Ordering::Relaxed);
            info!(
                TARGET,
                "first screen render received; view = {}, context = {}",
                Address::from_ptr(view),
                Address::from_ptr(context)
            );
        }

        // SAFETY: this is the context the game just passed, the call it
        // belongs to has not returned, and this is the game's own thread.
        crate::with_client(|client| unsafe {
            client.render_through(Address::from_ptr(view), Address::from_ptr(context));
        });
    }));
}

/// Installs every hook this build has the symbols for.
///
/// Returns how many went in. Anything that could not be installed is logged
/// with a reason; the client keeps running without it.
pub(crate) fn install(client: &mut Client) -> usize {
    let mut installed = 0;

    if install_player_tick(client) {
        installed += 1;
    }
    if install_game_mode_destroy_block(client) {
        installed += 1;
    }
    if install_screen_render(client) {
        installed += 1;
    }
    if install_present(client) {
        installed += 1;
    }
    if install_keyboard(client) {
        installed += 1;
    }
    if install_mouse(client) {
        installed += 1;
    }

    installed
}

/// Stands in front of the swap chain's `Present`, and draws there.
///
/// This is the client's own renderer: real type, real blending, and text whose
/// width can be measured. It supersedes drawing through the game's interface
/// renderer, which stands down as soon as a frame has been drawn here.
///
/// Needs no game symbols at all: the address comes out of a swap chain the
/// client makes for itself, so this works on every build and cannot go stale.
fn install_present(client: &mut Client) -> bool {
    match violence_render::install() {
        Ok(hook) => {
            for detour in hook.into_detours() {
                client.hooks_mut().adopt(Box::new(detour));
            }

            violence_render::swapchain::set_frame_handler(draw_overlay);
            true
        }
        Err(reason) => {
            warn!(TARGET, "could not reach the swap chain: {reason}");
            false
        }
    }
}

/// Draws one frame on the game's back buffer.
///
/// Runs on the game's render thread, inside `Present`, with the client's own
/// graphics behind it.
///
/// Unlike a tick, this frame is worth waiting a moment for. Everything the
/// client puts on screen is drawn inside this one call, so a frame that cannot
/// take the mutex draws nothing whatsoever — and a menu absent from scattered
/// frames is a menu that flickers. It shows up as flickering *while switching
/// things on and off* in particular, because that is when another thread is
/// most likely to be holding the client: a keypress and a click both arrive on
/// threads of their own.
fn draw_overlay(renderer: &mut dyn violence_sdk::render::Renderer) {
    crate::with_client_for_frame(|client| client.render_on(renderer));
}

/// Hooks the call that hands out the user-interface render context.
///
/// This is the only way the client draws anything, so a failure here is the
/// difference between a client that works and one that merely runs.
fn install_screen_render(client: &mut Client) -> bool {
    let Some(target) = client.game().symbols().function(func::SCREEN_VIEW_SETUP_AND_RENDER) else {
        info!(TARGET, "ScreenView::setupAndRender did not resolve; nothing will be drawn");
        return false;
    };

    // SAFETY: `target` is the first byte of `ScreenView::setupAndRender`,
    // identified in this build by the two arguments it takes, the visual tree
    // it reads out of `this`, and the virtual calls it makes on its second
    // argument. The detour takes the same two register arguments and returns
    // nothing.
    let replacement: ScreenViewSetupAndRender = screen_view_setup_and_render;
    let detour = unsafe {
        Detour::attach(
            "ScreenView::setupAndRender",
            target,
            Address::new(replacement as *const () as usize),
        )
    };

    match detour {
        Ok(detour) => {
            SCREEN_VIEW_SETUP_AND_RENDER.store(detour.trampoline().get(), Ordering::Relaxed);
            info!(TARGET, "ScreenView::setupAndRender hooked at {target}");
            client.hooks_mut().adopt(Box::new(detour));
            true
        }
        Err(reason) => {
            warn!(TARGET, "could not hook ScreenView::setupAndRender: {reason}");
            false
        }
    }
}

fn install_game_mode_destroy_block(client: &mut Client) -> bool {
    let Some(target) = client.game().symbols().function(func::GAME_MODE_DESTROY_BLOCK) else {
        return false;
    };

    // SAFETY: `target` is the first byte of `GameMode::destroyBlock`, found
    // from a string loaded inside it and verified to match this build once.
    // The detour takes the same three register arguments and returns in `al`.
    let replacement: GameModeDestroyBlock = game_mode_destroy_block;
    let detour = unsafe {
        Detour::attach(
            "GameMode::destroyBlock",
            target,
            Address::new(replacement as *const () as usize),
        )
    };

    match detour {
        Ok(detour) => {
            GAME_MODE_DESTROY_BLOCK.store(detour.trampoline().get(), Ordering::Relaxed);
            info!(TARGET, "GameMode::destroyBlock hooked at {target}");
            client.hooks_mut().adopt(Box::new(detour));
            true
        }
        Err(reason) => {
            warn!(TARGET, "could not hook GameMode::destroyBlock: {reason}");
            false
        }
    }
}

/// Hooks the player's per-tick update through its virtual table.
///
/// The first attempt at a tick hook went through `GameMode`, on the strength
/// of a slot index that matched the long-standing Bedrock layout. It fired
/// three times per block broken and never otherwise — the slot updates
/// breaking progress, not the world. So this one hangs off the player instead,
/// which ticks every tick by definition rather than by assumption.
///
/// A slot rather than a function address, because the class the game gives the
/// client overrides the method; patching the base function catches nothing.
fn install_player_tick(client: &mut Client) -> bool {
    let symbols = client.game().symbols();

    let Some(table) = symbols.global(global::LOCAL_PLAYER_VTABLE) else {
        info!(TARGET, "the LocalPlayer vtable did not resolve; staying on the timer");
        return false;
    };

    let Some(slot) = symbols.virtual_index(vidx::ACTOR_BASE_TICK) else {
        info!(TARGET, "Actor::baseTick has no slot index; staying on the timer");
        return false;
    };

    // SAFETY: `table` is the live player's virtual table, resolved from a
    // signature verified against this build, and `slot` is the per-tick entry
    // within it. The detour takes the same single `this` argument.
    let replacement: ActorTick = actor_tick;
    let hook = unsafe {
        VirtualHook::install(
            "Actor::baseTick",
            VirtualTable::at(table),
            slot,
            Address::new(replacement as *const () as usize),
        )
    };

    match hook {
        Ok(hook) => {
            ACTOR_BASE_TICK.store(hook.original().get(), Ordering::Relaxed);
            INSTALLED.store(true, Ordering::Relaxed);

            info!(TARGET, "Actor::baseTick hooked at slot {slot} of {table}");
            client.hooks_mut().adopt(Box::new(hook));
            true
        }
        Err(reason) => {
            warn!(TARGET, "could not hook the tick slot: {reason}");
            false
        }
    }
}

/// Tells the client to stop treating the game as its driver.
///
/// Deliberately does *not* clear the trampoline. While the detour is still
/// installed, every `GameMode::tick` the game makes arrives here, and this
/// function is the only thing that forwards it — dropping the pointer would
/// leave the game without its tick until the detour came off.
///
/// The trampoline stops being needed when the detour is dropped, which is what
/// restores the original bytes. Between that moment and the DLL unmapping
/// there is a window in which a game thread could still be inside this code;
/// the caller closes it by waiting before it unloads.
pub(crate) fn shutting_down() {
    INSTALLED.store(false, Ordering::Relaxed);
    RENDERING.store(false, Ordering::Relaxed);
    violence_render::swapchain::shutting_down();
}
