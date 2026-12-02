//! A small logging facade with pluggable sinks.
//!
//! The client runs inside somebody else's process, so it cannot assume a
//! console, a working directory or a healthy `stdout`. Core owns the routing
//! and the record format; whoever bootstraps the client installs the sinks it
//! can actually reach — see [`FileSink`] here and the console sink in
//! `violence-client`.

use core::fmt;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// How much a record matters, ordered least to most severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    /// A fixed-width tag, so log columns line up.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO ",
            Self::Warn => "WARN ",
            Self::Error => "ERROR",
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.tag().trim_end())
    }
}

/// One logged event, already formatted.
#[derive(Debug, Clone, Copy)]
pub struct Record<'a> {
    pub level: Level,
    /// The subsystem that logged, e.g. `"hooks"`.
    pub target: &'a str,
    pub message: &'a str,
    /// Milliseconds since the Unix epoch, for sinks that timestamp.
    pub timestamp_millis: u64,
}

impl Record<'_> {
    /// `12:34:56.789` in UTC.
    ///
    /// Deliberately dependency-free: a client log only ever needs to order
    /// events within one session.
    pub fn time_of_day(&self) -> String {
        let total_seconds = self.timestamp_millis / 1_000;
        let millis = self.timestamp_millis % 1_000;
        let seconds_today = total_seconds % 86_400;

        format!(
            "{:02}:{:02}:{:02}.{:03}",
            seconds_today / 3_600,
            (seconds_today % 3_600) / 60,
            seconds_today % 60,
            millis
        )
    }

    /// The single-line form every built-in sink writes.
    pub fn format_line(&self) -> String {
        format!("[{}] [{}] [{}] {}", self.time_of_day(), self.level.tag(), self.target, self.message)
    }
}

/// A destination for log records.
pub trait Sink: Send {
    fn write(&mut self, record: &Record<'_>);

    /// Flushes any buffering. Called when the client shuts down.
    fn flush(&mut self) {}
}

/// A sink that appends formatted lines to a file.
#[derive(Debug)]
pub struct FileSink {
    writer: BufWriter<File>,
}

impl FileSink {
    /// Opens `path` for appending, creating it and its parent if needed.
    pub fn create(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            crate::config::ensure_directory(parent)?;
        }

        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self { writer: BufWriter::new(file) })
    }
}

impl Sink for FileSink {
    fn write(&mut self, record: &Record<'_>) {
        // A failed log write must never take the game down with it.
        let _ = writeln!(self.writer, "{}", record.format_line());

        // Flushed per record on purpose. A client can be killed with the game
        // at any moment, and a log that stops several lines before the thing
        // that went wrong is worth very little.
        let _ = self.writer.flush();
    }

    fn flush(&mut self) {
        let _ = self.writer.flush();
    }
}

/// The routing table: a minimum level and the sinks to fan out to.
#[derive(Default)]
struct Router {
    sinks: Vec<Box<dyn Sink>>,
    minimum: Option<Level>,
}

impl Router {
    fn dispatch(&mut self, record: &Record<'_>) {
        for sink in &mut self.sinks {
            sink.write(record);
        }
    }
}

fn router() -> &'static Mutex<Router> {
    static ROUTER: OnceLock<Mutex<Router>> = OnceLock::new();
    ROUTER.get_or_init(|| Mutex::new(Router::default()))
}

/// Runs `action` against the router, recovering from a poisoned lock.
///
/// A panic inside a sink must not silence logging for the rest of the session;
/// losing the odd record is better than losing the log.
fn with_router<R>(action: impl FnOnce(&mut Router) -> R) -> R {
    let mut guard = router().lock().unwrap_or_else(PoisonError::into_inner);
    action(&mut guard)
}

/// Adds a destination. Records already emitted are not replayed.
pub fn add_sink(sink: Box<dyn Sink>) {
    with_router(|router| router.sinks.push(sink));
}

/// Sets the minimum level that reaches the sinks.
pub fn set_level(level: Level) {
    with_router(|router| router.minimum = Some(level));
}

/// Whether a record at `level` would be written.
///
/// Callers check this before formatting, so a suppressed `trace!` costs an
/// atomic load rather than an allocation.
pub fn is_enabled(level: Level) -> bool {
    with_router(|router| !router.sinks.is_empty() && router.minimum.is_some_and(|min| level >= min))
}

/// Formats and dispatches a record. Prefer the macros.
pub fn emit(level: Level, target: &str, message: fmt::Arguments<'_>) {
    let timestamp_millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);

    let message = message.to_string();
    let record = Record { level, target, message: &message, timestamp_millis };

    with_router(|router| {
        if router.minimum.is_some_and(|min| level >= min) {
            router.dispatch(&record);
        }
    });
}

/// Flushes and drops every sink. Call once, on the way out.
pub fn shutdown() {
    with_router(|router| {
        for sink in &mut router.sinks {
            sink.flush();
        }
        router.sinks.clear();
    });
}

/// Emits a record at an explicit level.
///
/// The other macros delegate here; use it directly when the level is a value.
#[macro_export]
macro_rules! log_at {
    ($level:expr, $target:expr, $($argument:tt)+) => {{
        let level = $level;
        if $crate::log::is_enabled(level) {
            $crate::log::emit(level, $target, ::core::format_args!($($argument)+));
        }
    }};
}

#[macro_export]
macro_rules! trace {
    ($target:expr, $($argument:tt)+) => {
        $crate::log_at!($crate::log::Level::Trace, $target, $($argument)+)
    };
}

#[macro_export]
macro_rules! debug {
    ($target:expr, $($argument:tt)+) => {
        $crate::log_at!($crate::log::Level::Debug, $target, $($argument)+)
    };
}

#[macro_export]
macro_rules! info {
    ($target:expr, $($argument:tt)+) => {
        $crate::log_at!($crate::log::Level::Info, $target, $($argument)+)
    };
}

#[macro_export]
macro_rules! warn {
    ($target:expr, $($argument:tt)+) => {
        $crate::log_at!($crate::log::Level::Warn, $target, $($argument)+)
    };
}

#[macro_export]
macro_rules! error {
    ($target:expr, $($argument:tt)+) => {
        $crate::log_at!($crate::log::Level::Error, $target, $($argument)+)
    };
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<String>>>);

    impl Sink for Recorder {
        fn write(&mut self, record: &Record<'_>) {
            self.0.lock().unwrap().push(record.format_line());
        }
    }

    #[test]
    fn levels_are_ordered_by_severity() {
        assert!(Level::Error > Level::Warn);
        assert!(Level::Trace < Level::Debug);
    }

    #[test]
    fn time_of_day_wraps_within_the_day() {
        let record = Record {
            level: Level::Info,
            target: "test",
            message: "",
            timestamp_millis: 86_400_000 + 45_296_789,
        };
        assert_eq!(record.time_of_day(), "12:34:56.789");
    }

    #[test]
    fn records_reach_sinks_and_respect_the_level() {
        // The router is process-wide, so this test owns it end to end.
        let recorder = Recorder::default();
        let lines = recorder.0.clone();

        set_level(Level::Info);
        add_sink(Box::new(recorder));

        crate::debug!("test", "suppressed");
        crate::warn!("test", "kept {}", 42);

        let captured = lines.lock().unwrap();
        assert_eq!(captured.len(), 1, "{captured:?}");
        assert!(captured[0].ends_with("[WARN ] [test] kept 42"), "{:?}", captured[0]);

        drop(captured);
        shutdown();
    }
}
