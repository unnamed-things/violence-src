//! Whether an interface currently owns the keyboard and the mouse.
//!
//! One boolean, and it exists because of where it has to be read from. Input
//! reaches the client through detours on game threads, and a detour decides
//! *right there* whether to forward the event to the game or swallow it. That
//! decision is normally made by asking the modules, which means taking the
//! mutex the whole client sits behind — and a detour must never wait on a
//! mutex, so it tries and gives up.
//!
//! Giving up is where input leaked. The render thread holds that mutex for as
//! long as a frame takes to draw, so at sixty frames a second a sizeable share
//! of every second is a window in which a click cannot be asked about and is
//! therefore handed to the game: the menu is open, the player swings, the
//! camera turns. The symptom is input "slipping through between frames", and
//! it is not a race the modules can fix, because they were never consulted.
//!
//! So the answer is published here instead, where it costs one atomic load
//! that no lock stands in front of. A menu says once that it owns input; every
//! detour that cannot reach the client falls back on that and swallows the
//! event rather than leaking it. A dropped click is invisible. A click that
//! reaches the world behind an open menu is not.

use core::sync::atomic::{AtomicBool, Ordering};

/// Set while something is holding the pointer and the keyboard.
static CAPTURING: AtomicBool = AtomicBool::new(false);

/// Says whether an interface owns input from now on.
///
/// Called by whatever opened or closed — a menu on enable and on disable. It
/// is a latch rather than a count because only one thing can own the pointer
/// at a time, and two owners would be a bug worth seeing rather than one worth
/// balancing away.
pub fn set(capturing: bool) {
    CAPTURING.store(capturing, Ordering::Release);
}

/// Whether an interface owns input right now.
pub fn is_active() -> bool {
    CAPTURING.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_is_off_until_something_claims_it() {
        set(false);
        assert!(!is_active());
        set(true);
        assert!(is_active());
        set(false);
        assert!(!is_active());
    }
}
