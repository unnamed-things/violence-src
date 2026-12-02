//! Violence: a modular client for Minecraft: Bedrock Edition on Windows.
//!
//! This crate is the DLL. It does the four things an entry point should do and
//! nothing else: start a thread, set up logging, build a
//! [`Client`](client::Client), and unload cleanly when asked.
//!
//! # Loading and unloading
//!
//! `DllMain` must not do real work — the loader lock is held while it runs, so
//! anything that allocates, loads a library or waits can deadlock the process.
//! It therefore starts a thread and returns immediately. That thread owns the
//! client for its whole life and calls `FreeLibraryAndExitThread` on the way
//! out, which is the only way a DLL can unload itself without pulling the
//! ground out from under its own code.
//!
//! Pressing `End` unloads the client.

mod client;
mod console;
mod discovery;
mod driver;
mod home;
mod hooks;
mod input;

use std::sync::{Mutex, OnceLock, PoisonError};

use violence_core::config;
use violence_core::config::data_directory;
use violence_core::log::{self, FileSink, Level};
use violence_core::{error, info};
use windows_sys::Win32::Foundation::{BOOL, HMODULE, TRUE};
use windows_sys::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, FreeLibraryAndExitThread, GetModuleHandleW,
};
use windows_sys::Win32::System::Threading::CreateThread;

use crate::client::Client;
use crate::driver::Driver;

const TARGET: &str = "violence";

/// Graphics libraries worth knowing about, most specific first.
///
/// Which of these the game loaded decides how a renderer of the client's own
/// would have to be built: the swap chain's `Present` is in the same place
/// either way, but everything behind it differs, and Direct2D can only be
/// pointed at a Direct3D 12 back buffer through an interop device. Asking the
/// process is the only way to know, and it costs one call each.
const GRAPHICS: &[&str] = &["d3d12.dll", "d3d11.dll", "dxgi.dll", "d2d1.dll", "dwrite.dll"];
const NAME: &str = concat!("Violence ", env!("CARGO_PKG_VERSION"));

/// Says which graphics libraries the game has loaded.
fn report_graphics() {
    let loaded: Vec<&str> = GRAPHICS
        .iter()
        .copied()
        .filter(|name| {
            let wide: Vec<u16> = name.encode_utf16().chain(core::iter::once(0)).collect();
            // SAFETY: a null-terminated wide string, and the call only looks a
            // module up — it does not load one or take a reference.
            !unsafe { GetModuleHandleW(wide.as_ptr()) }.is_null()
        })
        .collect();

    if loaded.is_empty() {
        info!(TARGET, "no graphics library recognised in this process");
    } else {
        info!(TARGET, "graphics: {}", loaded.join(", "));
    }
}

/// The module handle, kept so the client can unload itself.
static MODULE: OnceLock<usize> = OnceLock::new();

/// The client, once it has started.
///
/// Behind a mutex because game hooks will eventually drive it from their own
/// threads. Hook entry points should `try_lock` and skip the frame rather than
/// block: a stalled hook is a stalled game.
static CLIENT: OnceLock<Mutex<Client>> = OnceLock::new();

/// Runs `action` against the client if it is available and not already busy.
///
/// Returns `None` when the client has not started or another thread holds it.
///
/// Hooks use this from game threads, which is why it never waits: a client
/// busy on another thread costs a dropped tick, a blocked game thread costs a
/// visible stall.
pub(crate) fn with_client<R>(action: impl FnOnce(&mut Client) -> R) -> Option<R> {
    let mutex = CLIENT.get()?;
    let mut guard = mutex.try_lock().ok()?;
    Some(action(&mut guard))
}

/// How long an input hook will keep asking for the client before giving up.
///
/// Long enough to outlast a frame's drawing, which is the only thing that
/// realistically holds the client for any length of time, and short enough
/// that a person could not feel it if it were spent in full — which it almost
/// never is.
const INPUT_PATIENCE: core::time::Duration = core::time::Duration::from_millis(4);

/// How long the frame hook will keep asking before drawing nothing.
///
/// A third of a frame at sixty a second. Anything the client can be busy with
/// finishes far inside that, and if one ever does not, a late frame is a much
/// smaller thing than an empty one.
const FRAME_PATIENCE: core::time::Duration = core::time::Duration::from_millis(6);

/// Runs `action` against the client, waiting briefly if something else has it.
///
/// The difference from [`with_client`] is the whole point. A dropped *tick* is
/// invisible, so that one gives up at once. A dropped *click* is a click the
/// game gets instead of the menu, and a dropped *frame* is a menu that is not
/// on screen this time round — the client draws its whole interface inside one
/// call, so failing to take the mutex means drawing nothing at all, and a menu
/// that misses scattered frames reads as flickering.
///
/// Yielding rather than blocking keeps the promise a hook makes: the thread
/// never sleeps on the mutex, it steps aside and asks again.
///
/// Waiting is only safe because the wait is one-directional — the threads that
/// take this mutex are the game's tick, its input and its present, and none of
/// them waits on any of the others.
pub(crate) fn with_client_within<R>(
    patience: core::time::Duration,
    action: impl FnOnce(&mut Client) -> R,
) -> Option<R> {
    let mutex = CLIENT.get()?;
    let deadline = std::time::Instant::now() + patience;

    loop {
        if let Ok(mut guard) = mutex.try_lock() {
            return Some(action(&mut guard));
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::yield_now();
    }
}

/// Runs `action` against the client, waiting as long as an input hook may.
pub(crate) fn with_client_soon<R>(action: impl FnOnce(&mut Client) -> R) -> Option<R> {
    with_client_within(INPUT_PATIENCE, action)
}

/// Runs `action` against the client, waiting as long as a frame may.
pub(crate) fn with_client_for_frame<R>(action: impl FnOnce(&mut Client) -> R) -> Option<R> {
    with_client_within(FRAME_PATIENCE, action)
}

/// The client's thread: everything from attach to unload happens here.
///
/// # Safety
/// Called by the loader with the module handle as its argument.
unsafe extern "system" fn main_thread(module: *mut core::ffi::c_void) -> u32 {
    let _ = MODULE.set(module as usize);

    console::attach(NAME);

    // Settled before anything writes a file, and reported once logging is up.
    let (home, rejected) = home::choose(module.cast());
    config::set_data_directory(home.clone());

    install_logging();

    info!(TARGET, "{NAME} starting");
    info!(TARGET, "data directory: {}", home.display());
    for candidate in rejected {
        info!(TARGET, "  not writable: {}", candidate.display());
    }

    match Client::start() {
        Ok(client) => {
            // `set` only fails if something already started a client, which
            // would mean the DLL was injected twice.
            if CLIENT.set(Mutex::new(client)).is_err() {
                error!(TARGET, "a client is already running in this process");
            } else {
                let installed = with_client(hooks::install).unwrap_or(0);
                info!(TARGET, "{installed} hook(s) installed");

                report_graphics();

                // The driver takes the client per operation, so game threads
                // can reach it while this one is asleep.
                Driver::new().run();

                // The window procedure first: it points at code in this
                // module, and this module is about to stop existing.
                input::remove();
                hooks::shutting_down();
                if let Some(mutex) = CLIENT.get() {
                    let mut guard = mutex.lock().unwrap_or_else(PoisonError::into_inner);
                    guard.shutdown();
                }

                // A game thread may still be inside a detour that has just
                // been removed. Unmapping this module out from under it would
                // crash the game, so give it a moment to leave.
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
        Err(reason) => error!(TARGET, "cannot start: {reason}"),
    }

    info!(TARGET, "goodbye");
    log::shutdown();
    console::detach();

    // SAFETY: this thread owns nothing else by now, and
    // `FreeLibraryAndExitThread` does not return, so no code from this module
    // runs after it is unmapped.
    unsafe { FreeLibraryAndExitThread(module.cast(), 0) };
}

/// Sends log records to the console and to a file next to the config.
fn install_logging() {
    log::set_level(if cfg!(debug_assertions) { Level::Debug } else { Level::Info });

    if let Some(sink) = console::ConsoleSink::open() {
        log::add_sink(Box::new(sink));
    }

    let path = data_directory().join("violence.log");
    match FileSink::create(&path) {
        Ok(sink) => log::add_sink(Box::new(sink)),
        // Nothing to log this to yet; the console sink is already installed.
        Err(reason) => error!(TARGET, "no log file at {}: {reason}", path.display()),
    }
}

/// The loader's entry point.
///
/// # Safety
/// Called by the Windows loader. Everything here is required to be
/// loader-lock safe, which is why it does nothing but start a thread.
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    module: HMODULE,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> BOOL {
    const DLL_PROCESS_ATTACH: u32 = 1;

    if reason == DLL_PROCESS_ATTACH {
        // SAFETY: called during process attach with our own module handle.
        unsafe {
            DisableThreadLibraryCalls(module);

            CreateThread(
                core::ptr::null(),
                0,
                Some(main_thread),
                module.cast(),
                0,
                core::ptr::null_mut(),
            );
        }
    }

    TRUE
}
