// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! The location-transparent runner interface (RUST-RUN-1).
//!
//! A harness needs ONLY the [`Runner`] trait, so it runs the same on this machine ([`infantry-runner-local`]) or on another
//! one (`infantry-runner-link`). Everything that touches the OS is a runner capability, never harness code:
//! - processes: [`Runner::spawn`] piped or in a pseudo-terminal, [`Runner::write`], [`Runner::resize`], [`Runner::kill`],
//!   the [`ProcEvent`] stream ([`Runner::events`]);
//! - `pty-screen`: what a terminal program shows now ([`Runner::screen`], [`Runner::screen_text_since`]);
//! - `file-tail`: the lines appended to a file on the runner's host ([`Runner::tail`]);
//! - `hook-channel`: how a CLI's hooks reach the harness ([`Runner::hook_channel`]);
//! - `loopback-http`: requests to a server process the harness started there ([`Runner::http`], e.g. `opencode serve`);
//! - `staged-files`: files a CLI loads by path (a plugin, an extension) put on the runner's host ([`Runner::stage_file`]).
//!
//! Every path in this API is a path on the RUNNER's host. The trait is object-safe (`Arc<dyn Runner>`): methods return
//! boxed futures, so no `async-trait` macro is needed.
//!
//! **Frozen contract**: after its first integration this trait only grows additively (new methods with a default body,
//! new fields with `#[serde(default)]`, new variants of the `#[non_exhaustive]` enums).

pub mod hooks;
pub mod http;
pub mod lend;
#[cfg(feature = "test-support")]
pub mod suite;

pub use hooks::{HookCall, HookEndpoint};
pub use http::{HttpEvent, HttpRequest};
pub use lend::{LendingRunner, LentCredentials, LentVar, Masker};

use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use tokio::sync::mpsc;

/// The future every [`Runner`] method returns.
pub type RunnerFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, RunnerError>> + Send + 'a>>;

/// A process's runner-wide id (opaque; unique for the life of the runner).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProcId(pub String);

impl std::fmt::Display for ProcId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A terminal size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub rows: u16,
    pub cols: u16,
}

impl Size {
    /// Wide, so an interactive CLI rarely wraps its own status lines (the Kotlin PtyProcessRunner default).
    pub const DEFAULT: Size = Size { rows: 50, cols: 200 };
}

/// The CPU priority a process (and everything it starts) runs at. Kotlin `BuildPriority`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Priority {
    #[default]
    Normal,
    BelowNormal,
    Idle,
}

/// What to run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessSpec {
    /// The program: a path, or a name found on the runner host's PATH.
    pub program: String,
    pub args: Vec<String>,
    /// Set after [`ProcessSpec::env_remove`] is applied to the runner's inherited environment.
    #[serde(default)]
    pub env: Vec<(String, String)>,
    /// Exact names, or prefixes ending in `*`, removed from the inherited environment (case-insensitive).
    #[serde(default)]
    pub env_remove: Vec<String>,
    /// The working directory; `None` = the runner's own.
    #[serde(default)]
    pub cwd: Option<String>,
    /// `Some` = run in a pseudo-terminal of this size (output is the raw terminal stream; [`Runner::screen`] works);
    /// `None` = piped stdin/stdout/stderr.
    #[serde(default)]
    pub pty: Option<Size>,
    #[serde(default)]
    pub priority: Priority,
    /// WALL-1: the folders this process tree may write; empty = no OS wall. A runner that honours it runs the process (and
    /// everything it starts) so the operating system refuses a write or a delete anywhere else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wall: Vec<String>,
    /// RR-6: credentials lent to this process (never printed by `Debug`, never in argv). A remote runner carries them on the
    /// link's start; the runner puts them in the process env and masks them in its output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lent: Option<LentCredentials>,
    /// JSON files the runner makes ready on ITS host before it starts the process (a CLI's first-run config). Done by the
    /// runner that spawns, so a linked runner seeds its own disk, not the orchestrator's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seeds: Vec<JsonSeed>,
}

/// A JSON config file the runner prepares before a start: `set` keys are written, `defaults` keys only when absent. A missing
/// file is made (with its folders); a file that is not a JSON object is left alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonSeed {
    /// The file, resolved ON THE RUNNER: `${NAME}` is the value of NAME (the process env first, then the runner's own), `${NAME:-~}`
    /// falls back to the runner's home folder when NAME is unset or empty, and a leading `~` is that home folder.
    pub path: String,
    #[serde(default)]
    pub set: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub defaults: serde_json::Map<String, serde_json::Value>,
}

impl JsonSeed {
    /// Applies the seed on this host. True = the file was written.
    pub fn apply(&self, env: &[(String, String)]) -> bool {
        let resolved = expand_seed_path(&self.path, env);
        let path = std::path::Path::new(&resolved);
        let mut obj = match std::fs::read_to_string(path) {
            Ok(t) => match serde_json::from_str::<serde_json::Value>(&t) {
                Ok(serde_json::Value::Object(m)) => m,
                _ => return false,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
            Err(_) => return false,
        };
        let before = obj.clone();
        for (k, v) in &self.set {
            obj.insert(k.clone(), v.clone());
        }
        for (k, v) in &self.defaults {
            obj.entry(k.clone()).or_insert_with(|| v.clone());
        }
        if obj == before && path.exists() {
            return false;
        }
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        serde_json::to_string(&obj).is_ok_and(|t| std::fs::write(path, t).is_ok())
    }
}

/// The runner's home folder: the process env's HOME / USERPROFILE first (TEST-ISOLATE-1: a sandboxed spawn seeds its sandbox,
/// never the host's real home), then the runner's own.
fn runner_home_in(env: &[(String, String)]) -> String {
    let from = |n: &str| env.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone()).filter(|v| !v.is_empty());
    from("HOME").or_else(|| from("USERPROFILE")).unwrap_or_else(runner_home)
}

fn runner_home() -> String {
    std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default()
}

/// Expands `${NAME}`, `${NAME:-~}` and a leading `~` on this host (see [`JsonSeed::path`]).
pub fn expand_seed_path(path: &str, env: &[(String, String)]) -> String {
    let lookup = |n: &str| -> Option<String> {
        env.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone()).or_else(|| std::env::var(n).ok()).filter(|v| !v.is_empty())
    };
    let mut out = String::new();
    let mut rest = path;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('}') else { break };
        let inner = &rest[i + 2..i + j];
        let (name, fallback) = inner.split_once(":-").map_or((inner, None), |(n, f)| (n, Some(f)));
        let fb = |f: &str| if f == "~" { runner_home_in(env) } else { f.to_string() };
        out.push_str(&lookup(name).unwrap_or_else(|| fallback.map(fb).unwrap_or_default()));
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    match out.strip_prefix('~') {
        Some(t) => format!("{}{t}", runner_home_in(env)),
        None => out,
    }
}

impl ProcessSpec {
    pub fn new(program: impl Into<String>, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        ProcessSpec { program: program.into(), args: args.into_iter().map(Into::into).collect(), ..Default::default() }
    }

    pub fn pty(mut self, size: Size) -> Self {
        self.pty = Some(size);
        self
    }

    pub fn cwd(mut self, dir: impl Into<String>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

/// A started process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcHandle {
    pub id: ProcId,
    /// The OS pid on the runner's host, when it has one.
    #[serde(default)]
    pub pid: Option<u32>,
}

/// What a process does, in order. [`ProcEvent::Exited`] is always the last event and comes once the output is drained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ProcEvent {
    /// Stdout bytes (piped), or the raw terminal stream (pty; a terminal has no stderr).
    Output(Vec<u8>),
    /// Stderr bytes (piped only).
    Stderr(Vec<u8>),
    /// The exit code (a killed process reports what the OS gives, usually 1 on Windows, 128+signal elsewhere).
    Exited(i32),
}

/// How much [`Runner::kill`] kills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum KillScope {
    /// The process and every descendant (a Job Object on Windows, the process group elsewhere).
    Tree,
    /// Only the direct child.
    Process,
}

/// Who the runner is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pong {
    /// The runner build's version.
    pub version: String,
    /// `windows`, `linux`, `macos` (Rust's `std::env::consts::OS`).
    pub os: String,
    /// The harness CLIs found on the runner host (the names it was asked to look for).
    #[serde(default)]
    pub harnesses: Vec<String>,
}

/// A pseudo-terminal's screen now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSnapshot {
    pub size: Size,
    /// The visible rows as text (trailing blanks trimmed), top to bottom.
    pub rows: Vec<String>,
    /// (row, col), zero-based.
    pub cursor: (u16, u16),
    /// Characters ever appended to the plain-text scrollback: a mark for [`Runner::screen_text_since`].
    pub total: u64,
    /// The last bytes ever written to the terminal, at most this many characters of plain text (escapes stripped).
    pub tail: String,
}

/// Where [`Runner::tail`] starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum TailFrom {
    /// The whole file.
    Start,
    /// Only what is appended after the call (what is there now is history).
    End,
    /// From this byte offset.
    Offset(u64),
}

/// A file to follow on the runner's host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailSpec {
    pub path: String,
    pub from: TailFrom,
}

/// Why a runner call failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RunnerError {
    /// No process with this id (never spawned, or released).
    NotFound(String),
    /// The call makes no sense for this process or runner (a screen of a piped process, resize without a pty).
    Unsupported(String),
    /// The process already exited.
    Exited(String),
    /// An OS error on the runner's host.
    Io(String),
    /// The runner is unreachable (a remote link dropped).
    Disconnected(String),
}

impl std::fmt::Display for RunnerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunnerError::NotFound(m) => write!(f, "no such process: {m}"),
            RunnerError::Unsupported(m) => write!(f, "unsupported: {m}"),
            RunnerError::Exited(m) => write!(f, "process exited: {m}"),
            RunnerError::Io(m) => write!(f, "io: {m}"),
            RunnerError::Disconnected(m) => write!(f, "runner disconnected: {m}"),
        }
    }
}

impl std::error::Error for RunnerError {}

impl From<std::io::Error> for RunnerError {
    fn from(e: std::io::Error) -> Self {
        RunnerError::Io(e.to_string())
    }
}

/// The runner seam. Local or remote, a harness cannot tell which.
pub trait Runner: Send + Sync {
    /// A short stable name: `local`, or the remote runner's id.
    fn id(&self) -> &str;

    /// Who the runner is; a remote runner's liveness check (ping/pong first).
    fn ping(&self) -> RunnerFuture<'_, Pong>;

    /// Starts a process. Its events are buffered until the first [`Runner::events`] call, so none is lost.
    fn spawn(&self, spec: ProcessSpec) -> RunnerFuture<'_, ProcHandle>;

    /// Writes to the process's stdin (piped) or types into its terminal (pty).
    fn write<'a>(&'a self, id: &'a ProcId, data: &'a [u8]) -> RunnerFuture<'a, ()>;

    /// Closes a piped process's stdin (a CLI that reads to EOF needs it). A pty's input stays open: this does nothing.
    fn close_input<'a>(&'a self, id: &'a ProcId) -> RunnerFuture<'a, ()>;

    /// Resizes a pty process's terminal (the program sees the new size). [`RunnerError::Unsupported`] for a piped process.
    fn resize<'a>(&'a self, id: &'a ProcId, size: Size) -> RunnerFuture<'a, ()>;

    /// Kills the process (and with [`KillScope::Tree`] every descendant). Killing an exited process is not an error.
    fn kill<'a>(&'a self, id: &'a ProcId, scope: KillScope) -> RunnerFuture<'a, ()>;

    /// The process's events. The first subscriber gets everything since spawn; a later one from now on; every subscriber
    /// gets [`ProcEvent::Exited`] (a subscriber after the exit gets it at once), then the channel closes.
    fn events<'a>(&'a self, id: &'a ProcId) -> RunnerFuture<'a, mpsc::UnboundedReceiver<ProcEvent>>;

    /// RR-8: the process's events again from stream position `after` (a cursor a previous attach consumed up to), for an
    /// orchestrator that restarted and re-attaches to a process it placed. A runner without a stream position replays
    /// everything ([`Runner::events`]).
    fn attach<'a>(&'a self, id: &'a ProcId, after: i64) -> RunnerFuture<'a, mpsc::UnboundedReceiver<ProcEvent>> {
        let _ = after;
        self.events(id)
    }

    /// A pty process's screen now (also after it exited, until released).
    fn screen<'a>(&'a self, id: &'a ProcId) -> RunnerFuture<'a, ScreenSnapshot>;

    /// The plain text a pty process drew after scrollback mark [mark] ([`ScreenSnapshot::total`]), at most [max] characters
    /// (the newest kept). "What was drawn after X": an answered dialog is history.
    fn screen_text_since<'a>(&'a self, id: &'a ProcId, mark: u64, max: usize) -> RunnerFuture<'a, String>;

    /// Follows a file on the runner's host: each whole line appended (CR trimmed, blank lines dropped). A missing file is
    /// waited for; a file that shrank is read again from its start. Dropping the receiver stops the tail.
    fn tail(&self, spec: TailSpec) -> RunnerFuture<'_, mpsc::UnboundedReceiver<String>>;

    /// A fresh hook channel: a loopback URL a blocking hook POSTs to and an events file a command hook appends to, both on
    /// the runner's host. Dropping the endpoint closes it.
    fn hook_channel(&self) -> RunnerFuture<'_, HookEndpoint>;

    /// Forgets an exited process (its screen and buffered state). A running one is killed (tree) first.
    fn release<'a>(&'a self, id: &'a ProcId) -> RunnerFuture<'a, ()>;

    /// `loopback-forward`: opens a port on the RUNNER host's loopback whose connections reach [target_port] on the loopback
    /// of the machine this runner is driven from (the orchestrator's own daemon), so a harness there can use it as if it
    /// were local. Answers the runner-host port; asking again for the same target answers the same port. Default:
    /// unsupported (the local runner already shares the machine).
    fn forward_loopback(&self, _target_port: u16) -> RunnerFuture<'_, u16> {
        Box::pin(async { Err(RunnerError::Unsupported("loopback-forward is not offered by this runner".into())) })
    }

    /// `loopback-http`: one request to a server on the runner host's loopback (a process the harness started there), made
    /// by the runner on its host. The response streams as [`HttpEvent`]s (a server-sent events stream stays open until the
    /// server closes it or the receiver is dropped). Non-loopback URLs are refused. Default: unsupported.
    fn http(&self, req: HttpRequest) -> RunnerFuture<'_, mpsc::UnboundedReceiver<HttpEvent>> {
        let _ = req;
        Box::pin(async { Err(RunnerError::Unsupported("loopback-http".into())) })
    }

    /// `staged-files`: puts [contents] in a file called [name] (a plain file name, no folders) in the runner's own staging
    /// folder on its host, rewritten only when it differs, and returns its absolute path there. For files a CLI loads by
    /// path (a plugin, an extension). Default: unsupported.
    fn stage_file<'a>(&'a self, name: &'a str, contents: &'a [u8]) -> RunnerFuture<'a, String> {
        let _ = (name, contents);
        Box::pin(async { Err(RunnerError::Unsupported("staged-files".into())) })
    }
}

#[cfg(test)]
mod json_seed_tests {
    use super::JsonSeed;

    #[test]
    fn seed_makes_the_file_and_keeps_existing_values() {
        let dir = std::env::temp_dir().join(format!("seed-{}", std::process::id()));
        let path = dir.join("sub").join(".claude.json");
        let mut seed = JsonSeed { path: path.to_string_lossy().into_owned(), ..Default::default() };
        seed.set.insert("done".into(), true.into());
        seed.defaults.insert("theme".into(), "dark".into());
        assert!(seed.apply(&[]));
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!((v["done"].as_bool(), v["theme"].as_str()), (Some(true), Some("dark")));
        std::fs::write(&path, r#"{"theme":"light"}"#).unwrap();
        assert!(seed.apply(&[]));
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!((v["done"].as_bool(), v["theme"].as_str()), (Some(true), Some("light")));
        assert!(!seed.apply(&[]), "nothing to change");
        std::fs::write(&path, "not json").unwrap();
        assert!(!seed.apply(&[]), "an unparseable file is left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_expands_on_the_runner() {
        use super::expand_seed_path as x;
        let env = vec![("CFG".to_string(), "/data/claude".to_string())];
        assert_eq!(x("${CFG}/.claude.json", &env), "/data/claude/.claude.json");
        assert_eq!(x("${CFG_UNSET_X:-/fb}/a", &env), "/fb/a");
        assert_eq!(x("${CFG_UNSET_X:-~}/.claude.json", &env), format!("{}/.claude.json", super::runner_home()));
    }

    /// TEST-ISOLATE-1 guard: a spawn whose env points HOME/USERPROFILE at a sandbox seeds the sandbox; the host's real home
    /// path is never the target (it is only compared, never opened).
    #[test]
    fn seed_with_a_sandboxed_home_never_targets_the_real_home() {
        let sandbox = std::env::temp_dir().join(format!("seed-home-{}", std::process::id()));
        let sb = sandbox.to_string_lossy().into_owned();
        let env = vec![("HOME".to_string(), sb.clone()), ("USERPROFILE".to_string(), sb.clone())];
        let mut seed = JsonSeed { path: "${CLAUDE_CFG_UNSET_ISOLATE:-~}/.claude.json".into(), ..Default::default() };
        seed.set.insert("hasCompletedOnboarding".into(), true.into());
        let target = super::expand_seed_path(&seed.path, &env);
        assert!(target.starts_with(&sb), "{target} is outside the sandbox");
        assert_ne!(target, format!("{}/.claude.json", super::runner_home()), "real home targeted");
        assert_eq!(super::expand_seed_path("~/.codex/x", &env), format!("{sb}/.codex/x"));
        assert!(seed.apply(&env));
        assert!(sandbox.join(".claude.json").is_file());
        let _ = std::fs::remove_dir_all(&sandbox);
    }
}
