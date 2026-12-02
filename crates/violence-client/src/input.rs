//! Reading the keyboard from the game's own window.
//!
//! Polling `GetAsyncKeyState` is the obvious way to read a keyboard and it is
//! the wrong one here. Minecraft on Windows is a packaged app whose window is
//! a `Windows.UI.Core.CoreWindow`, and keys typed into it do not reliably
//! reach the legacy async key state that polling reads — which is exactly the
//! symptom the client had: keybinds worked while its own console was focused
//! and did nothing while the game was.
//!
//! So the client subclasses the window instead. Every key message the game
//! receives passes through [`window_procedure`] first, which is worth more
//! than correctness alone: a message the client claims is never forwarded, so
//! the arrow keys that drive a menu do not also steer the player. Polling
//! could never do that, because by the time a poll sees a key the game has
//! already had it.
//!
//! Finding the window is the part that is not obvious, and the first attempt
//! here got it wrong. A packaged app's real input window is a
//! `Windows.UI.Core.CoreWindow` parented to a frame window owned by a
//! *different process*, so enumerating this process's top-level windows finds
//! nothing — `EnumWindows` walks top-level windows only, and the core window
//! is somebody else's child.
//!
//! The swap chain knows, because it was created for that very window, so the
//! handle comes from there. Which means keys wait on the first presented
//! frame, and [`ensure`] is what picks them up when it arrives.
//!
//! No game symbols are involved. This is Win32 all the way down, so it works
//! on every build the client loads on and needs nothing from a profile.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};

use violence_core::input::{Key, KeyState};
use violence_core::{info, warn};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, GetKeyboardState, MapVirtualKeyW, ToUnicodeEx, MAPVK_VK_TO_VSC,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcA, CallWindowProcW, GetWindowLongPtrW, IsWindowUnicode, SetWindowLongPtrW,
    GWLP_WNDPROC, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDPROC,
};

const TARGET: &str = "input";

/// Bit thirty of a key message's `lParam` is set when the key was already
/// down, which is the keyboard repeating rather than a fresh press.
const REPEAT: isize = 1 << 30;

/// What a virtual key means under the keyboard layout in use.
///
/// The client's first-choice input route is the game's own `Keyboard::feed`,
/// which is reliable inside a packaged app but hands over physical virtual
/// keys and nothing else. A text field wants what the key *means* — `ф` on a
/// Russian layout, not `A` — and only the layout can say.
///
/// Only asked while an interface owns the keyboard, and that restraint is not
/// tidiness. `ToUnicodeEx` is not a pure function: it consumes and updates the
/// layout's dead-key state, so calling it for every keystroke of ordinary play
/// would quietly change what the *game* receives when somebody types an accent.
/// While the menu is open the game is receiving nothing anyway.
pub(crate) fn translate_key(key: Key) -> Option<char> {
    if !violence_core::capture::is_active() {
        return None;
    }

    let mut state = [0_u8; 256];
    // SAFETY: Windows fills exactly the 256-byte keyboard-state array.
    if unsafe { GetKeyboardState(state.as_mut_ptr()) } == 0 {
        return None;
    }

    let code = u32::from(key.code());
    let mut output = [0_u16; 4];

    // SAFETY: every buffer is passed with its own length, and the layout asked
    // for is the one belonging to the thread this key arrived on.
    let written = unsafe {
        ToUnicodeEx(
            code,
            MapVirtualKeyW(code, MAPVK_VK_TO_VSC),
            state.as_ptr(),
            output.as_mut_ptr(),
            i32::try_from(output.len()).unwrap_or(1),
            0,
            GetKeyboardLayout(0),
        )
    };

    // Exactly one unit: zero is a key with no character, a negative count is a
    // dead key waiting for the next one, and more than one is a composition
    // that a single-character event cannot carry.
    (written == 1).then(|| char::from_u32(u32::from(output[0]))).flatten()
}

/// The window that was subclassed, so it can be put back.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// The procedure that was there before, and the one messages are handed on to.
static ORIGINAL: AtomicIsize = AtomicIsize::new(0);

/// Whether the window speaks Unicode, which decides how to call the original.
static UNICODE: AtomicUsize = AtomicUsize::new(0);

/// Whether the client is reading keys from the window rather than by polling.
pub(crate) fn is_installed() -> bool {
    WINDOW.load(Ordering::Relaxed) != 0
}

/// Set once the game's own keyboard feed is being read instead.
static GAME_READS_KEYS: AtomicBool = AtomicBool::new(false);

/// Says that keys now come from the game rather than from window messages.
///
/// Both routes deliver the same transitions and the client would drop the
/// duplicates anyway, but only one of them can decide whether the game sees a
/// key — so exactly one of them is allowed to try.
pub(crate) fn keys_come_from_the_game() {
    GAME_READS_KEYS.store(true, Ordering::Relaxed);
}

/// Hands a key message to the client, and says whether it was claimed.
fn deliver(message: u32, key: WPARAM, details: LPARAM) -> bool {
    let pressed = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;

    // A held key repeats at the system's rate. It is not a new transition,
    // but text fields need it for Backspace and arrow-key repeat.
    if pressed && details & REPEAT != 0 {
        let Ok(code) = u16::try_from(key) else { return false };
        return catch_unwind(AssertUnwindSafe(|| crate::driver::deliver_repeat(Key::from_code(code))))
            .unwrap_or(false);
    }

    let Ok(code) = u16::try_from(key) else {
        return false;
    };

    // A panic here would unwind into the window procedure, which is the
    // game's own call stack.
    catch_unwind(AssertUnwindSafe(|| {
        crate::driver::deliver_key(Key::from_code(code), KeyState::from_down(pressed))
    }))
    .unwrap_or(false)
}

/// Stands in front of the game's own window procedure.
///
/// # Safety
/// Installed only as a window procedure, and only over the procedure whose
/// address is in `ORIGINAL`.
unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    key: WPARAM,
    details: LPARAM,
) -> LRESULT {
    match message {
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
            if !GAME_READS_KEYS.load(Ordering::Relaxed) =>
        {
            if deliver(message, key, details) {
                // Claimed: the game never learns the key was pressed, which is
                // what stops a menu's arrow keys from also steering the player.
                return 0;
            }
        }
        WM_KILLFOCUS => {
            // Every key is released the moment the window loses focus. Without
            // this, alt-tabbing while a key is down leaves the client
            // believing it is still held for as long as the game runs.
            let _ = catch_unwind(AssertUnwindSafe(crate::driver::release_all_keys));
        }
        WM_CHAR if !GAME_READS_KEYS.load(Ordering::Relaxed) => {
            // WM_CHAR is Windows' layout-aware translation layer.  Taking it
            // here lets fields accept Cyrillic and every other Unicode layout
            // instead of guessing an ASCII letter from a virtual key.
            if let Some(character) = char::from_u32(key as u32) {
                if !character.is_control()
                    && catch_unwind(AssertUnwindSafe(|| crate::driver::deliver_text(character)))
                        .unwrap_or(false)
                {
                    return 0;
                }
            }
        }
        _ => {}
    }

    let original = ORIGINAL.load(Ordering::Relaxed);
    let unicode = UNICODE.load(Ordering::Relaxed) != 0;

    // SAFETY: `original` is the procedure this module displaced, and every
    // argument is passed through untouched. Which of the two call forms is
    // correct was decided by asking the window itself.
    unsafe {
        let procedure = core::mem::transmute::<isize, WNDPROC>(original);
        if unicode {
            CallWindowProcW(procedure, window, message, key, details)
        } else {
            CallWindowProcA(procedure, window, message, key, details)
        }
    }
}

/// Starts reading keys from the game's window, once there is one to read.
///
/// Called repeatedly and cheap after the first success. The window cannot be
/// known until the game has presented a frame, so this is a thing that becomes
/// possible rather than a thing that is done at startup.
///
/// Failing is not fatal — the driver keeps polling — but it is worth saying
/// out loud, because polling is the mode in which keybinds do not work while
/// the game is focused.
pub(crate) fn ensure() -> bool {
    if is_installed() {
        return true;
    }

    let Some(window) = violence_render::swapchain::core_window() else {
        return false;
    };

    install(window as HWND)
}

/// Stands in front of `window`'s procedure.
fn install(window: HWND) -> bool {
    // SAFETY: the handle came from the swap chain the game presents through.
    let unicode = unsafe { IsWindowUnicode(window) } != 0;
    // SAFETY: as above; reading the procedure never changes anything.
    let original = unsafe { GetWindowLongPtrW(window, GWLP_WNDPROC) };
    if original == 0 {
        warn!(TARGET, "the window has no procedure to stand in front of");
        return false;
    }

    ORIGINAL.store(original, Ordering::Relaxed);
    UNICODE.store(usize::from(unicode), Ordering::Relaxed);

    // Through a pointer rather than straight to an integer: a function item
    // is not a number, and the compiler is right to say so.
    let replacement = window_procedure as *const () as isize;
    // SAFETY: the replacement has the signature a window procedure must have
    // and forwards everything it does not claim to the procedure just read.
    let previous = unsafe { SetWindowLongPtrW(window, GWLP_WNDPROC, replacement) };
    if previous == 0 {
        warn!(TARGET, "could not stand in front of the window procedure");
        ORIGINAL.store(0, Ordering::Relaxed);
        return false;
    }

    WINDOW.store(window as isize, Ordering::Relaxed);
    info!(TARGET, "reading keys from the game's window (unicode: {unicode})");
    true
}

/// Puts the window's own procedure back.
///
/// Called before the DLL unmaps. Skipping it would leave the window pointing
/// at code that is about to stop existing, which is a crash on the next
/// keystroke rather than a leak.
pub(crate) fn remove() {
    let window = WINDOW.swap(0, Ordering::Relaxed);
    let original = ORIGINAL.swap(0, Ordering::Relaxed);

    if window == 0 || original == 0 {
        return;
    }

    // SAFETY: the window was subclassed by this module and `original` is the
    // procedure that was displaced.
    unsafe { SetWindowLongPtrW(window as HWND, GWLP_WNDPROC, original) };
    info!(TARGET, "the window's own procedure is back");
}
