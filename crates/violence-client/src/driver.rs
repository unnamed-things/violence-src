//! What makes the client tick — literally.
//!
//! A client is driven by something: ideally the game's own tick and frame,
//! reached through hooks. Until the symbols for those resolve on a given
//! build there is nothing to hook, so this timer stands in. It runs on the
//! client's own thread, delivers the same [`TickEvent`] the hook would, and
//! polls the keyboard for keybinds.
//!
//! The changeover is automatic and reversible: the driver watches whether game
//! ticks are actually arriving and stands down or steps back in accordingly.
//! Modules see no difference, because they were never told where their events
//! came from.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use violence_core::input::{Key, KeyState};
use violence_core::{debug, error, info, warn};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

const TARGET: &str = "driver";

/// Twenty ticks a second, matching the game.
const TICK_INTERVAL: Duration = Duration::from_millis(50);

/// How often keys are sampled. Fast enough that a tap is never missed.
const POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Pressing this unloads the client.
const UNLOAD_KEY: Key = Key::END;

/// How long the game may go without ticking before the timer takes over.
///
/// Generous on purpose: ticks are 50ms apart at best, and a world that is
/// loading, or a frame that ran long, leaves gaps several times that. Being
/// impatient here does no harm to the client but fills the log with handovers
/// that say nothing.
const TICK_SILENCE: Duration = Duration::from_millis(500);

/// Set when something asks the client to unload.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Keys currently believed to be down.
///
/// Shared rather than owned by the [`Driver`], because there are two ways in:
/// the window procedure, which sees keys as the game does, and this thread's
/// polling, which is the fallback when the window could not be subclassed.
/// One list means a key cannot be held according to one path and released
/// according to the other.
static HELD: Mutex<Vec<Key>> = Mutex::new(Vec::new());

/// Feeds one key transition to the client, and says whether it was claimed.
///
/// The single door both input paths come through. Repeated states are dropped
/// here rather than by each caller, so a poll that sees a key still down and a
/// window message that never repeats behave the same way.
///
/// Claiming matters only for the window path, where a claimed key is not
/// forwarded to the game at all.
pub(crate) fn deliver_key(key: Key, state: KeyState) -> bool {
    let down = state.is_pressed();

    {
        let Ok(mut held) = HELD.lock() else {
            return false;
        };

        if held.contains(&key) == down {
            return false;
        }

        if down {
            held.push(key);
        } else {
            held.retain(|other| *other != key);
        }
    }

    dispatch(key, state)
}

/// Sends an OS key-repeat without changing the held-key state. Repeats are
/// meaningful to text editing but must remain invisible to toggle keybinds.
pub(crate) fn deliver_repeat(key: Key) -> bool {
    crate::with_client_soon(|client| client.key_repeat(key))
        .unwrap_or_else(violence_core::capture::is_active)
}

/// Whether the keyboard hook has already delivered this key's press.
pub(crate) fn is_held(key: Key) -> bool {
    HELD.lock().is_ok_and(|held| held.contains(&key))
}

/// Delivers text after Windows has translated a physical key with the active
/// keyboard layout. Unlike key transitions this is not stateful and must not
/// be deduplicated: holding a key is allowed to produce repeated letters.
pub(crate) fn deliver_text(character: char) -> bool {
    crate::with_client_soon(|client| client.text(character))
        .unwrap_or_else(violence_core::capture::is_active)
}

/// Releases everything the client thinks is held.
///
/// Called when the window loses focus. Without it, alt-tabbing while a key is
/// down leaves that key held for as long as the game runs, because the release
/// arrives at whatever window took the focus.
pub(crate) fn release_all_keys() {
    let Ok(mut held) = HELD.lock() else {
        return;
    };

    let stuck: Vec<Key> = core::mem::take(&mut held);
    drop(held);

    for key in stuck {
        dispatch(key, KeyState::Released);
    }
}

/// Acts on a transition that has already been recorded.
fn dispatch(key: Key, state: KeyState) -> bool {
    if key == UNLOAD_KEY {
        if state.is_pressed() {
            warn!(TARGET, "unload key pressed");
            request_stop();
        }

        // Claimed either way: the key that unloads the client has no business
        // also reaching the game.
        return true;
    }

    // Unreachable and something owns the keyboard: swallow the key rather than
    // hand it to the game. A key the menu never saw is a key that did nothing;
    // a key forwarded while a menu is open walks the player around behind it.
    crate::with_client_soon(|client| client.key(key, state))
        .unwrap_or_else(violence_core::capture::is_active)
}

/// Asks the driver to stop at the next opportunity.
pub(crate) fn request_stop() {
    STOPPING.store(true, Ordering::Relaxed);
}

pub(crate) fn is_stopping() -> bool {
    STOPPING.load(Ordering::Relaxed)
}

/// Drives the client until it is asked to stop.
#[derive(Debug)]
pub(crate) struct Driver {
    last_tick: Instant,
    /// Tick count last seen from the hook, to spot new ones arriving.
    seen_ticks: u64,
    /// When a new game tick was last seen.
    last_game_tick: Instant,
    /// What is delivering ticks, so a change can be reported once.
    driven_by: Driven,
    /// Tick total when the driver last changed, to measure each burst.
    ticks_at_handover: u64,
}

impl Default for Driver {
    fn default() -> Self {
        Self::new()
    }
}

impl Driver {
    pub(crate) fn new() -> Self {
        Self {
            last_tick: Instant::now(),
            seen_ticks: 0,
            last_game_tick: Instant::now(),
            driven_by: Driven::Timer,
            ticks_at_handover: 0,
        }
    }

    /// Runs until [`request_stop`] is called or the unload key is pressed.
    ///
    /// The client is taken for each individual operation rather than held for
    /// the life of the loop. Holding it would lock out the game's own tick
    /// hook, which takes the same mutex from a game thread and must never
    /// wait for this thread's sleep to finish.
    pub(crate) fn run(&mut self) {
        info!(TARGET, "running; press {UNLOAD_KEY} to unload");

        while !is_stopping() {
            // The window only exists once the game has presented, so this is
            // tried until it takes rather than once at startup.
            crate::input::ensure();
            Self::poll_keys();
            self.synthesise_tick();

            // Both of these are things the client must do but must not do
            // while it is held: one spends time in the mixer, the other in the
            // filesystem, and every millisecond either takes with the client
            // locked is a millisecond the render thread cannot draw in.
            //
            // The interface asks for its notes from whichever game thread
            // switched a module, and that thread *is* holding the client while
            // it asks. This one holds nothing.
            violence_ui::sound::pump();
            Self::flush_settings();

            std::thread::sleep(POLL_INTERVAL);
        }

        info!(TARGET, "stopping");
    }

    /// Feeds key transitions to the client.
    ///
    /// The fallback, used only when the game's window could not be subclassed.
    ///
    /// Polling cannot claim a key — by the time a poll sees one the game has
    /// already had it — and on a packaged app it frequently cannot see one at
    /// all, which is why it is second choice rather than first. Only keys
    /// something is actually interested in are sampled either way.
    ///
    /// Two sources of those, and the second is why this is not just the
    /// keybinds: a module that is an interface in its own right asks for the
    /// keys it navigates with, and only while it is open.
    fn poll_keys() {
        if crate::input::is_installed() {
            return;
        }

        let mut watched: Vec<Key> = crate::with_client(|client| {
            let modules = client.modules();
            let mut keys: Vec<Key> =
                modules.bound_keys().into_iter().map(|(_, key)| key).collect();
            keys.extend(modules.watched_keys());
            keys
        })
        .unwrap_or_default();

        watched.push(UNLOAD_KEY);
        watched.sort_unstable();
        watched.dedup();

        for key in watched {
            deliver_key(key, KeyState::from_down(is_down(key)));
        }
    }

    /// Writes the settings out, with the client released while it happens.
    ///
    /// Taken and recorded under the lock, written outside it. The window in
    /// between is one where the settings could change again, and nothing is
    /// lost if they do: the revision recorded is the one that was written, so
    /// a change that arrives mid-write is simply still outstanding afterwards.
    fn flush_settings() {
        let pending = crate::with_client(crate::client::Client::pending_save).flatten();
        let Some((file, config, revision)) = pending else {
            return;
        };

        if let Err(error) = file.save(&config) {
            // Deliberately not recorded as saved, so it is tried again on the
            // next pass rather than being remembered as done.
            error!(TARGET, "could not save the config: {error}");
            return;
        }

        debug!(TARGET, "config saved to {}", file.path().display());
        crate::with_client(|client| client.saved(revision));
    }

    /// Delivers a tick when the game is not delivering one itself.
    ///
    /// The test is whether ticks are actually *arriving*, not whether a hook
    /// is installed. `GameMode` only exists while a world is loaded, so the
    /// hook falls silent in menus — and a client that stood down on the
    /// strength of having installed it would simply stop running there.
    fn synthesise_tick(&mut self) {
        let delivered = crate::hooks::ticks_delivered();
        if delivered != self.seen_ticks {
            self.seen_ticks = delivered;
            self.last_game_tick = Instant::now();
            self.note_driver(Driven::Game);
            return;
        }

        // Wait out a real gap before concluding the game has stopped ticking.
        // Measured in time, not in poll counts: `sleep` on Windows rounds up to
        // the system timer's granularity, so a count of polls is a count of
        // something whose duration is not known.
        if crate::hooks::is_installed() && self.last_game_tick.elapsed() < TICK_SILENCE {
            return;
        }

        self.note_driver(Driven::Timer);

        let elapsed = self.last_tick.elapsed();
        if elapsed < TICK_INTERVAL {
            return;
        }

        self.last_tick = Instant::now();
        crate::with_client(|client| {
            client.tick(elapsed.as_secs_f32());

            // Only while the game is not offering frames of its own. The
            // render hook fires this event with a real renderer behind it;
            // firing it from here as well would run every module twice a
            // frame. Until it does, the event still goes out with nothing to
            // draw on, so frame-driven module state keeps moving.
            if !crate::hooks::is_rendering() {
                client.render(0.0);
            }
        });
    }

    /// Reports a change of driver, and only a change.
    ///
    /// The tick count comes along because the pattern of the changes is the
    /// interesting part: a hook that delivers a short burst and stops is not a
    /// per-tick function at all, and that is only visible from the counts. The
    /// frame count comes along beside it because the two answer different
    /// questions — ticks say the client is alive, frames say it is visible —
    /// and a client that ticks without ever drawing looks fine in every other
    /// line of the log.
    fn note_driver(&mut self, driver: Driven) {
        if self.driven_by == driver {
            return;
        }

        self.driven_by = driver;
        let total = crate::hooks::ticks_delivered();
        let frames = crate::hooks::frames_delivered();

        match driver {
            Driven::Game => {
                info!(
                    TARGET,
                    "the game's own tick is driving the client ({total} ticks, {frames} frames                      so far)"
                );
            }
            Driven::Timer => {
                let burst = total - self.ticks_at_handover;
                info!(
                    TARGET,
                    "game ticks stopped after {burst}; back on the timer ({frames} frames drawn)"
                );
            }
        }

        self.ticks_at_handover = total;
    }
}

/// What is currently delivering ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Driven {
    Timer,
    Game,
}

/// Whether a key is currently held.
fn is_down(key: Key) -> bool {
    if !key.is_bound() {
        return false;
    }

    // SAFETY: `GetAsyncKeyState` takes a virtual-key code and touches nothing
    // of ours. The high bit of the result means "currently down".
    let state = unsafe { GetAsyncKeyState(i32::from(key.code())) };
    state as u16 & 0x8000 != 0
}
