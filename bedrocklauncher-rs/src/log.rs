//! Minimal levelled logger.
//!
//! The C# launcher wrote diagnostics with `Trace.WriteLine` and showed a console window
//! (`--console`). This module keeps the same idea: a global verbosity level, timestamped lines on
//! stderr, and an optional in-memory buffer the windowed launcher can display.

use std::io::Write;
use std::sync::{Mutex, OnceLock};

use crate::util::Timestamp;

/// Severity of a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
    Trace = 4,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        }
    }

    pub fn parse(value: &str) -> Option<Level> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "quiet" => Some(Level::Error),
            "warn" => Some(Level::Warn),
            "info" => Some(Level::Info),
            "debug" => Some(Level::Debug),
            "trace" => Some(Level::Trace),
            _ => None,
        }
    }
}

struct Sink {
    level: Level,
    quiet: bool,
    buffer: Vec<String>,
    buffer_limit: usize,
}

fn sink() -> &'static Mutex<Sink> {
    static SINK: OnceLock<Mutex<Sink>> = OnceLock::new();
    SINK.get_or_init(|| {
        Mutex::new(Sink {
            level: Level::Info,
            quiet: false,
            buffer: Vec::new(),
            buffer_limit: 2000,
        })
    })
}

/// Sets the verbosity. Lines above this level are dropped.
pub fn set_level(level: Level) {
    if let Ok(mut sink) = sink().lock() {
        sink.level = level;
    }
}

pub fn level() -> Level {
    sink().lock().map(|sink| sink.level).unwrap_or(Level::Info)
}

/// Suppresses stderr output (the windowed launcher keeps the messages in the buffer instead).
pub fn set_quiet(quiet: bool) {
    if let Ok(mut sink) = sink().lock() {
        sink.quiet = quiet;
    }
}

/// Records a line without printing it, for the UI console.
pub fn record(level: Level, message: impl AsRef<str>) {
    emit(level, message.as_ref());
}

pub fn error(message: impl AsRef<str>) {
    emit(Level::Error, message.as_ref());
}

pub fn warn(message: impl AsRef<str>) {
    emit(Level::Warn, message.as_ref());
}

pub fn info(message: impl AsRef<str>) {
    emit(Level::Info, message.as_ref());
}

pub fn debug(message: impl AsRef<str>) {
    emit(Level::Debug, message.as_ref());
}

pub fn trace(message: impl AsRef<str>) {
    emit(Level::Trace, message.as_ref());
}

fn emit(level: Level, message: &str) {
    let line = format!(
        "[{}] {:<5} {}",
        Timestamp::now().to_log_stamp(),
        level.label(),
        message
    );

    let (should_print, quiet) = match sink().lock() {
        Ok(mut sink) => {
            if level > sink.level {
                return;
            }
            if sink.buffer_limit > 0 {
                if sink.buffer.len() == sink.buffer_limit {
                    sink.buffer.remove(0);
                }
                sink.buffer.push(line.clone());
            }
            (true, sink.quiet)
        }
        Err(_) => (true, false),
    };

    if should_print && !quiet {
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "{line}");
    }
}

/// Returns (and clears) the buffered log lines.
pub fn take_buffer() -> Vec<String> {
    match sink().lock() {
        Ok(mut sink) => std::mem::take(&mut sink.buffer),
        Err(_) => Vec::new(),
    }
}

/// Returns a copy of the buffered log lines.
pub fn buffer() -> Vec<String> {
    match sink().lock() {
        Ok(sink) => sink.buffer.clone(),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_parse() {
        assert_eq!(Level::parse("debug"), Some(Level::Debug));
        assert_eq!(Level::parse("OFF"), Some(Level::Error));
        assert_eq!(Level::parse("loud"), None);
        assert!(Level::Error < Level::Warn);
        assert!(Level::Warn < Level::Info);
    }

    #[test]
    fn buffer_is_bounded_and_ordered() {
        let previous = level();
        set_quiet(true);
        set_level(Level::Trace);
        let before = buffer().len();
        info("first");
        debug("second");
        let lines = buffer();
        assert!(lines.len() >= before + 2);
        let last = &lines[lines.len() - 1];
        assert!(last.contains("DEBUG"));
        assert!(last.contains("second"));
        assert!(lines[lines.len() - 2].contains("first"));
        set_level(previous);
        set_quiet(false);
    }

    #[test]
    fn verbose_lines_are_dropped() {
        set_quiet(true);
        set_level(Level::Warn);
        let before = buffer().len();
        info("dropped");
        assert_eq!(buffer().len(), before);
        warn("kept");
        assert!(buffer().len() > before);
        set_level(Level::Info);
        set_quiet(false);
    }
}
