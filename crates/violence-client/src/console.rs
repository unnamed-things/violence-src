//! A console to log into, and the sink that writes to it.
//!
//! The game is a windowed application with no console of its own, so one is
//! allocated on the way in and freed on the way out. Writes go through a
//! handle opened on `CONOUT$` rather than through `std::io::stdout`, because
//! the standard handles were captured before the console existed.

use std::io::Write;

use violence_core::log::{Level, Record, Sink};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_GENERIC_WRITE, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    AllocConsole, FreeConsole, GetConsoleMode, SetConsoleMode, SetConsoleTitleW, WriteConsoleW,
    ENABLE_VIRTUAL_TERMINAL_PROCESSING,
};

/// Attaches a console to the process and titles it.
///
/// Returns whether one was created; a second call is harmless and reports
/// `false`, which is what happens if something else already allocated one.
pub(crate) fn attach(title: &str) -> bool {
    // SAFETY: both calls are safe on any thread; `AllocConsole` fails
    // harmlessly if the process already has a console.
    unsafe {
        if AllocConsole() == 0 {
            return false;
        }

        let wide: Vec<u16> = title.encode_utf16().chain(core::iter::once(0)).collect();
        SetConsoleTitleW(wide.as_ptr());
        true
    }
}

/// Releases the console.
pub(crate) fn detach() {
    // SAFETY: safe whether or not a console is attached.
    unsafe { FreeConsole() };
}

/// Writes log records to the attached console, in colour.
#[derive(Debug)]
pub(crate) struct ConsoleSink {
    handle: HANDLE,
    colour: bool,
}

impl ConsoleSink {
    /// Opens the console for writing.
    ///
    /// Returns `None` when there is no console, so the caller can fall back to
    /// the log file rather than losing records.
    pub(crate) fn open() -> Option<Self> {
        let name: Vec<u16> = "CONOUT$".encode_utf16().chain(core::iter::once(0)).collect();

        // SAFETY: a null-terminated name and constant flags; the returned
        // handle is checked before use and closed on drop.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_GENERIC_WRITE,
                FILE_SHARE_WRITE,
                core::ptr::null(),
                OPEN_EXISTING,
                0,
                core::ptr::null_mut(),
            )
        };

        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return None;
        }

        let colour = enable_virtual_terminal(handle);
        Some(Self { handle, colour })
    }

    fn paint(level: Level) -> &'static str {
        match level {
            Level::Trace => "\x1b[90m",
            Level::Debug => "\x1b[36m",
            Level::Info => "\x1b[37m",
            Level::Warn => "\x1b[33m",
            Level::Error => "\x1b[31m",
        }
    }

    fn write_wide(&mut self, text: &str) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut written = 0_u32;

        // SAFETY: `wide` is valid for the length passed, and the handle came
        // from `CreateFileW` on the console.
        unsafe {
            WriteConsoleW(
                self.handle,
                wide.as_ptr().cast(),
                wide.len() as u32,
                &raw mut written,
                core::ptr::null(),
            );
        }
    }
}

impl Sink for ConsoleSink {
    fn write(&mut self, record: &Record<'_>) {
        let line = record.format_line();

        if self.colour {
            self.write_wide(&format!("{}{line}\x1b[0m\r\n", Self::paint(record.level)));
        } else {
            self.write_wide(&format!("{line}\r\n"));
        }
    }

    fn flush(&mut self) {
        let _ = std::io::stdout().flush();
    }
}

impl Drop for ConsoleSink {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateFileW` and is closed once.
        unsafe { CloseHandle(self.handle) };
    }
}

// SAFETY: a console handle may be used from any thread; the sink is only ever
// touched behind the logger's own lock.
unsafe impl Send for ConsoleSink {}

/// Turns on ANSI escape handling, reporting whether colour is usable.
fn enable_virtual_terminal(handle: HANDLE) -> bool {
    let mut mode = 0_u32;

    // SAFETY: `mode` is a live local and the handle is a console handle.
    unsafe {
        if GetConsoleMode(handle, &raw mut mode) == 0 {
            return false;
        }
        SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}
