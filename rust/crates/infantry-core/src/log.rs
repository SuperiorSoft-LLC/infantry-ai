// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! LOG-TS-1: the daemon's log line. Every line is `<RFC3339 local time with ms> <LEVEL> <module>: <message>`, so a stall
//! in the log can be dated and traced to its module. The message text after that prefix is unchanged.
//!
//! Lines go to stderr (the standalone daemon's stderr is its `daemon.log`). A host that runs the daemon in its own
//! process can also send them to a file with [`to_file`]; that file is capped by size and rotated (`<file>.1` ...
//! `<file>.<keep>`), so it never grows without bound. Lines under the level set with [`set_level`] (default `info`)
//! are dropped; `debug` is off by default because it is the costly choice.

use std::fmt::Arguments;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

/// `limits.log.maxBytes`: the size a log file the daemon writes itself reaches before it is rotated.
pub const MAX_BYTES_KEY: &str = "limits.log.maxBytes";
/// `limits.log.maxBytes` default: 10 MB per file.
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;
/// `limits.log.files`: the rotated generations kept besides the live file.
pub const FILES_KEY: &str = "limits.log.files";
/// `limits.log.files` default: generations kept.
pub const FILES: usize = 5;
/// `log.level`: the lowest level written (`debug`, `info`, `warn`, `error`).
pub const LEVEL_KEY: &str = "log.level";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }

    pub fn parse(s: &str) -> Option<Level> {
        match s.trim().to_ascii_lowercase().as_str() {
            "debug" | "trace" => Some(Level::Debug),
            "info" => Some(Level::Info),
            "warn" | "warning" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }
}

static MIN: AtomicU8 = AtomicU8::new(Level::Info as u8);

/// The lowest level written from now on.
pub fn set_level(level: Level) {
    MIN.store(level as u8, Ordering::Relaxed);
}

pub fn enabled(level: Level) -> bool {
    level as u8 >= MIN.load(Ordering::Relaxed)
}

/// One log line, without its newline.
pub fn line(level: Level, target: &str, msg: &str) -> String {
    let ts = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.3f%:z");
    format!("{ts} {:<5} {target}: {msg}", level.name())
}

struct FileSink {
    path: PathBuf,
    file: File,
    size: u64,
    max_bytes: u64,
    keep: usize,
}

static FILE: Mutex<Option<FileSink>> = Mutex::new(None);

/// From now on every line is also appended to `path`, which is rotated once it would pass `max_bytes`
/// (`path` -> `path.1` -> ... -> `path.<keep>`, the oldest dropped). Zero takes the default.
pub fn to_file(path: &Path, max_bytes: u64, keep: usize) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let max_bytes = if max_bytes == 0 { MAX_BYTES } else { max_bytes };
    let keep = if keep == 0 { FILES } else { keep };
    *FILE.lock().unwrap_or_else(|p| p.into_inner()) = Some(FileSink { path: path.to_path_buf(), file, size, max_bytes, keep });
    Ok(())
}

/// Stops writing to the file set with [`to_file`].
pub fn no_file() {
    *FILE.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

fn generation(path: &Path, n: usize) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

/// Shifts `path` to `path.1` and so on, dropping `path.<keep>`.
pub fn rotate(path: &Path, keep: usize) {
    let _ = std::fs::remove_file(generation(path, keep));
    for n in (1..keep).rev() {
        let _ = std::fs::rename(generation(path, n), generation(path, n + 1));
    }
    let _ = std::fs::rename(path, generation(path, 1));
}

impl FileSink {
    fn write(&mut self, text: &str) {
        let len = text.len() as u64 + 1;
        if self.size > 0 && self.size + len > self.max_bytes {
            rotate(&self.path, self.keep);
            if let Ok(f) = OpenOptions::new().create(true).append(true).open(&self.path) {
                self.file = f;
                self.size = 0;
            }
        }
        if writeln!(self.file, "{text}").is_ok() {
            self.size += len;
        }
    }
}

/// Writes one line at `level` from `target` (the caller's module path). Use the [`ilog!`](crate::ilog) macro.
pub fn emit(level: Level, target: &str, args: Arguments<'_>) {
    if !enabled(level) {
        return;
    }
    let text = line(level, target, &args.to_string());
    let _ = writeln!(std::io::stderr().lock(), "{text}");
    if let Some(sink) = FILE.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        sink.write(&text);
    }
}

/// `ilog!(info, "...", args)`: one timestamped daemon log line (levels `debug`, `info`, `warn`, `error`).
#[macro_export]
macro_rules! ilog {
    (debug, $($arg:tt)*) => { $crate::log::emit($crate::log::Level::Debug, module_path!(), format_args!($($arg)*)) };
    (info, $($arg:tt)*) => { $crate::log::emit($crate::log::Level::Info, module_path!(), format_args!($($arg)*)) };
    (warn, $($arg:tt)*) => { $crate::log::emit($crate::log::Level::Warn, module_path!(), format_args!($($arg)*)) };
    (error, $($arg:tt)*) => { $crate::log::emit($crate::log::Level::Error, module_path!(), format_args!($($arg)*)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_starts_with_an_rfc3339_ms_timestamp_then_level_and_module() {
        let l = line(Level::Info, "infantry_daemon::server", "[infantry] listening on 18901");
        let (ts, rest) = l.split_once(' ').unwrap();
        let parsed = chrono::DateTime::parse_from_rfc3339(ts).expect("rfc3339");
        assert_eq!(ts.split_once('.').unwrap().1.len(), 3 + 6, "ms then the offset: {ts}");
        assert!(parsed.timestamp_millis() > 0);
        assert_eq!(rest, "INFO  infantry_daemon::server: [infantry] listening on 18901", "message unchanged after the prefix");
        assert!(line(Level::Warn, "m", "x").contains(" WARN  m: x"));
    }

    #[test]
    fn levels_order_and_parse() {
        assert!(Level::Debug < Level::Info && Level::Warn < Level::Error);
        assert_eq!(Level::parse(" Warning "), Some(Level::Warn));
        assert_eq!(Level::parse("loud"), None);
    }

    #[test]
    fn the_file_sink_rotates_at_its_size_cap_and_keeps_n_generations() {
        let dir = std::env::temp_dir().join(format!("ilog-rotate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("infantry-ai.log");
        to_file(&path, 200, 2).unwrap();
        for i in 0..40 {
            emit(Level::Error, "rot", format_args!("line {i:03} {}", "x".repeat(20)));
        }
        no_file();
        let live = std::fs::metadata(&path).unwrap().len();
        assert!(live <= 200, "live file capped: {live}");
        assert!(generation(&path, 1).is_file() && generation(&path, 2).is_file());
        assert!(!generation(&path, 3).exists(), "only `keep` generations kept");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.lines().last().unwrap().ends_with("line 039 xxxxxxxxxxxxxxxxxxxx"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
