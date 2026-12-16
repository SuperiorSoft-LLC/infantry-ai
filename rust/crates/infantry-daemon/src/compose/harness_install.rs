// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! The `harness_install_status` and `harness_install` frames (RUST PARITY of Kotlin `HarnessInstaller` +
//! `NodeRuntimeInstaller`, ONBOARD-2): detect the agent CLIs on this machine and install them with npm into the app's OWN
//! folder (`<state>/harness-tools`), so a clean PC needs no admin rights and no Node.js of its own.
//!
//! - `harness_install_status` -> `harness_install_status`: every harness (id, label, npm package, state, version, path),
//!   the npm found, whether Node.js can be installed by the daemon, whether an install is running and its log lines.
//! - `harness_install {ids, update, runtime}` -> `harness_install_result {started}`: the work runs on a thread; the log
//!   (`<id>: installed <version>` / `<id>: failed - <reason>`, the lines the wizard reads) is in the next status answers.
//!
//! Node.js is the nodejs.org LTS Windows zip, checked against the release's SHASUMS256.txt, unpacked flat into the
//! prefix (the layout npm uses for a global prefix on Windows); nothing needs to be on PATH.
//! The prefix is added to this process's PATH (at start and after each install) so the harnesses find what it installed.
//!
//! Ticket cb8e3048: the state comes from the files on every answer, never from an earlier answer. A CLI is `installed` (its
//! command is there and runs), `broken` (traces are left but it cannot run: an npm shim whose program was deleted, a package
//! folder with no command, a `--version` that fails) or `missing`. `broken` carries `problem` and `repair: true`; a repair
//! (`harness_install {ids, repair: true}`, also what a plain install does to a broken CLI) removes the file-proven leftovers
//! first and runs npm again. Removing a gone or broken CLI cleans what is left instead of being refused.
use infantry_core::frames::{Envelope, FrameCtx, FrameUnit, Refusal};
use infantry_protocol::frames as pf;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

const FRAMES: &[&str] = &[pf::HARNESS_INSTALL_STATUS, pf::HARNESS_INSTALL];
const DIST_BASE: &str = "https://nodejs.org/dist";
/// One npm install may not take longer than this (a named limit, not a hidden one).
const NPM_TIMEOUT: Duration = Duration::from_secs(900);
/// The log line that carries npm's latest output, rewritten in place while the install runs.
const NPM_LIVE: &str = "[npm] ";
/// The log line that carries the Node.js download's progress, rewritten in place.
const NODE_DOWNLOAD: &str = "[node] downloading ";
/// How long a probed status is served as is before a background refresh (`INFANTRY_HARNESS_STATUS_TTL_SECS` overrides it). The
/// answer never waits for the probes: it is the last good one, and a changed refresh is pushed to the clients.
const STATUS_TTL_SECS: u64 = 300;
const VERSION_TIMEOUT: Duration = Duration::from_secs(8);
/// How many Node.js LTS lines an install tries before it gives up (INFANTRY-LINUX-1: the newest one may not start on a bare server).
const NODE_LINES_TRIED: usize = 3;
const NODE_GUIDANCE: &str = "Node.js is not installed on this machine. Infantry AI can install it for you into its own folder (no admin prompt).";
const NODE_MANUAL: &str = "Install Node.js from nodejs.org, then press Check again.";

/// One harness CLI the installer knows: `(id, label, command, npm package)`.
const KNOWN: &[(&str, &str, &str, &str)] = &[
    ("claude", "Claude Code", "claude", "@anthropic-ai/claude-code"),
    ("codex", "Codex", "codex", "@openai/codex"),
    ("opencode", "OpenCode", "opencode", "opencode-ai"),
    ("pi", "Pi", "pi", "@earendil-works/pi-coding-agent"),
];

/// The file a probe read: its modified time and length; None = it could not be read.
type Stamp = Option<(SystemTime, u64)>;
type Versions = HashMap<PathBuf, (Stamp, Option<String>)>;

pub struct HarnessInstall {
    prefix: PathBuf,
    log: Arc<Mutex<Vec<String>>>,
    busy: Arc<AtomicBool>,
    /// `<cli> --version` per path, valid while the program's file is unchanged (a reinstall or a delete changes it). A failed
    /// probe is kept too (the files-only answer shows it as broken) but probed again on every refresh.
    versions: Arc<Mutex<Versions>>,
    /// Runs after an install, before it reports done: the daemon's harness list is rebuilt so it shows the new CLI.
    on_changed: Arc<dyn Fn() + Send + Sync>,
    /// Runs when the install is over and the report no longer says busy: the daemon pushes it to every client, so a window that
    /// did not start the install (another window, the CLI) re-reads the report.
    on_done: Arc<dyn Fn() + Send + Sync>,
    /// The last probed report and when it was made; served at once, refreshed behind the answer.
    snapshot: Mutex<Option<(Instant, Value)>>,
    refreshing: AtomicBool,
    me: std::sync::Weak<HarnessInstall>,
}

impl HarnessInstall {
    pub fn new(state_dir: &Path, on_changed: Arc<dyn Fn() + Send + Sync>, on_done: Arc<dyn Fn() + Send + Sync>) -> Arc<HarnessInstall> {
        let prefix = state_dir.join("harness-tools");
        infantry_proc::user_path::refresh_with(infantry_proc::user_path::registry_dirs, true);
        add_to_path(&prefix);
        let me = Arc::new_cyclic(|w| HarnessInstall { prefix, log: Arc::default(), busy: Arc::default(), versions: Arc::default(), on_changed, on_done, snapshot: Mutex::new(None), refreshing: AtomicBool::new(false), me: w.clone() });
        me.refresh_behind(); // warm: the first UI open finds a probed answer
        me
    }

    /// The last good report at once (never a probe on the caller's thread); a stale or missing one is refreshed on a thread.
    // ---- the seams cli_locations and the agent tools use ----

    /// The harness status report (the `harness_install_status` body).
    pub fn status_report(&self) -> Value {
        self.report_cached()
    }

    /// Starts an install in the background; an unknown id is refused before anything runs.
    pub fn begin(&self, ids: Vec<String>, update: bool, repair: bool) -> Result<(), String> {
        if let Some(bad) = ids.iter().find(|i| !KNOWN.iter().any(|k| k.0 == i.as_str())) {
            return Err(format!("unknown harness '{bad}'"));
        }
        self.start(ids, update, false, repair)
    }

    /// Why harness `id`'s CLI cannot start on this machine, read from the files only (no process start): gone, or traces of
    /// it left with the program deleted. None = it looks fine, or `id` is not a CLI this installer knows.
    pub fn launch_problem(&self, id: &str) -> Option<String> {
        let (_, label, cmd, pkg) = KNOWN.iter().find(|k| k.0 == id)?;
        let ins = inspect(&self.prefix, cmd, pkg);
        match (&ins.path, &ins.problem) {
            (_, Some(why)) => Some(format!("{label} ({cmd}) is broken on this machine: {why}. Open Setup and press Repair (or run `infantry harness-install {id} --repair`).")),
            (None, None) => Some(format!("{label} ({cmd}) is not installed on this machine. Open Setup and press Install (or run `infantry harness-install {id}`).")),
            _ => None,
        }
    }

    /// The harness CLIs this installer knows, as `(id, label)`.
    pub fn clis() -> Vec<(&'static str, &'static str)> {
        KNOWN.iter().map(|k| (k.0, k.1)).collect()
    }

    /// Where harness `id` runs from without an override: `(path, source)`, source `path` (the user's own) or `app` (the
    /// app's private copy). None = not found (or not a known harness).
    pub fn located(&self, id: &str) -> Option<(PathBuf, &'static str)> {
        let cmd = KNOWN.iter().find(|k| k.0 == id)?.2;
        find_user_cli(&self.prefix, cmd).map(|p| (p, "path")).or_else(|| find_private_cli(&self.prefix, cmd).map(|p| (p, "app")))
    }

    /// The answer is built from the files every time (cheap: no process starts), so a deleted or broken CLI shows at once,
    /// never a stale "installed" (ticket cb8e3048). Versions come from the probe cache; a stale or unprobed one is refreshed behind.
    fn report_cached(&self) -> Value {
        let v = self.report_with(false); // an install is polled every 1.5 s; cached versions only
        if !self.busy.load(Ordering::SeqCst) {
            let ttl = Duration::from_secs(std::env::var("INFANTRY_HARNESS_STATUS_TTL_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(STATUS_TTL_SECS));
            let stale = self.snapshot.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_none_or(|(at, _)| at.elapsed() > ttl);
            let unprobed = v["harnesses"].as_array().into_iter().flatten().any(|h| h["state"] == "installed" && h["installedVersion"].is_null());
            if stale || unprobed {
                self.refresh_behind();
            }
        }
        v
    }

    fn refresh_behind(&self) {
        if self.refreshing.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(me) = self.me.upgrade() else { return };
        std::thread::spawn(move || {
            let fresh = me.report_with(true);
            // Only a report that differs from one already served is pushed: the first (warm-up) probe has no earlier answer
            // any client could hold, so it is not a change (SESSIONS-SUITE-RED-1: it was a stray push at daemon start).
            let changed = me.snapshot.lock().unwrap_or_else(|e| e.into_inner()).replace((Instant::now(), fresh.clone())).is_some_and(|(_, old)| old["harnesses"] != fresh["harnesses"]);
            me.refreshing.store(false, Ordering::SeqCst);
            if changed {
                (me.on_done)();
            }
        });
    }

    /// A progress line that is rewritten in place (the latest npm line, the download percent) instead of piling up: it replaces the
    /// last log entry when that one starts with [prefix].
    fn live(log: &Mutex<Vec<String>>, prefix: &str, line: impl Into<String>) {
        let mut l = log.lock().unwrap_or_else(|e| e.into_inner());
        match l.last_mut() {
            Some(last) if last.starts_with(prefix) => *last = line.into(),
            _ => l.push(line.into()),
        }
    }

    fn note(log: &Mutex<Vec<String>>, line: impl Into<String>) {
        let mut l = log.lock().unwrap_or_else(|e| e.into_inner());
        l.push(line.into());
        let n = l.len();
        if n > 200 {
            l.drain(..n - 200);
        }
    }

    #[cfg(test)]
    fn report(&self) -> Value {
        self.report_with(true)
    }

    /// [probe] false: no `--version` process is started; a version not yet known reads as installed with no version.
    fn report_with(&self, probe: bool) -> Value {
        infantry_proc::user_path::refresh();
        let npm = find_npm(&self.prefix);
        let installable = npm.is_none() && node_platform().is_some();
        let harnesses: Vec<Value> = KNOWN
            .iter()
            .map(|(id, label, cmd, pkg)| {
                let ins = inspect(&self.prefix, cmd, pkg);
                let path = ins.path.clone();
                let (state, version, problem) = match (&path, &ins.problem) {
                    (_, Some(why)) => ("broken", None, Some(why.clone())),
                    (None, None) => ("missing", None, None),
                    (Some(p), None) => match self.version_of(p, probe) {
                        Some(Some(v)) => ("installed", Some(v), None),
                        None => ("installed", None, None), // not probed yet
                        Some(None) => ("broken", None, Some(format!("`{cmd} --version` failed or did not answer within {} s", VERSION_TIMEOUT.as_secs()))),
                    },
                };
                let managed = path.as_ref().is_some_and(|p| p.starts_with(&self.prefix));
                // A private copy the user's own install makes redundant (and used to shadow): offered for removal, never removed silently.
                let private = if find_user_cli(&self.prefix, cmd).is_some() { find_private_cli(&self.prefix, cmd) } else { None };
                json!({ "privateCopy": private.map(|p| p.display().to_string()), "id": id, "label": label, "npmPackage": pkg, "state": state, "installedVersion": version,
                        "path": path.map(|p| p.display().to_string()), "managed": managed, "problem": problem, "repair": state == "broken" })
            })
            .collect();
        let guidance = if npm.is_some() { Value::Null } else { json!(if installable { NODE_GUIDANCE } else { NODE_MANUAL }) };
        json!({
            "harnesses": harnesses, "prefixDir": self.prefix.display().to_string(),
            "npmPath": npm.map(|p| p.display().to_string()), "guidance": guidance, "nodeInstallable": installable,
            "busy": self.busy.load(Ordering::SeqCst), "log": *self.log.lock().unwrap_or_else(|e| e.into_inner()),
        })
    }

    /// `<cli> --version`, once per path while its program's file is unchanged (a probe can cost a process start).
    /// None = not probed (no probe allowed now); Some(None) = the probe failed; Some(Some(v)) = the version.
    fn version_of(&self, path: &Path, probe: bool) -> Option<Option<String>> {
        let stamp = stamp_of(path);
        let cached = self.versions.lock().unwrap_or_else(|e| e.into_inner()).get(path).filter(|(s, _)| *s == stamp).map(|(_, v)| v.clone());
        // A running install is polled every 1.5 s: probing four CLIs would delay every answer by seconds (a probe is a process start,
        // slow under antivirus), and the progress bar would only show once the probes ended. Cached versions only while busy.
        let may_probe = probe && !self.busy.load(Ordering::SeqCst);
        match cached {
            Some(Some(v)) => return Some(Some(v)),
            // A failed probe is probed again on every refresh: it may have been a CLI still being unpacked, or a slow start.
            Some(None) if !may_probe => return Some(None),
            None if !may_probe => return None,
            _ => {}
        }
        let v = read_version(path);
        self.versions.lock().unwrap_or_else(|e| e.into_inner()).insert(path.to_path_buf(), (stamp_of(path), v.clone()));
        Some(v)
    }

    fn start(&self, ids: Vec<String>, update: bool, runtime: bool, repair: bool) -> Result<(), String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err("an install is already running".into());
        }
        let (prefix, log, busy) = (self.prefix.clone(), self.log.clone(), self.busy.clone());
        let (versions, on_changed, on_done, me) = (self.versions.clone(), self.on_changed.clone(), self.on_done.clone(), self.me.clone());
        std::thread::spawn(move || {
            run_install(&prefix, &log, &ids, update, runtime, repair);
            add_to_path(&prefix);
            versions.lock().unwrap_or_else(|e| e.into_inner()).clear();
            if let Some(me) = me.upgrade() {
                *me.snapshot.lock().unwrap_or_else(|e| e.into_inner()) = None; // the CLIs changed: no stale answer
            }
            on_changed();
            busy.store(false, Ordering::SeqCst);
            on_done();
        });
        Ok(())
    }
}

impl FrameUnit for HarnessInstall {
    fn name(&self) -> &'static str {
        "harness-install"
    }
    fn frames(&self) -> &'static [&'static str] {
        FRAMES
    }
    fn handle(&self, env: &Envelope, _ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let (ty, data) = match env.r#type.as_str() {
            pf::HARNESS_INSTALL_STATUS => (pf::HARNESS_INSTALL_STATUS, self.report_cached()),
            pf::HARNESS_INSTALL => {
                let req: Value = if env.data.trim().is_empty() { json!({}) } else { serde_json::from_str(&env.data).map_err(|e| Refusal::new(pf::HARNESS_INSTALL, e))? };
                let ids: Vec<String> = req["ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
                if let Some(bad) = ids.iter().find(|i| !KNOWN.iter().any(|k| k.0 == i.as_str())) {
                    return Err(Refusal::new(pf::HARNESS_INSTALL, format!("unknown harness '{bad}'")));
                }
                if let Some(rm) = req["remove"].as_array() {
                    let mut removed = Vec::new();
                    for id in rm.iter().filter_map(Value::as_str) {
                        let Some((_, _, cmd, pkg)) = KNOWN.iter().find(|k| k.0 == id) else { return Err(Refusal::new(pf::HARNESS_INSTALL, format!("unknown harness '{id}'"))) };
                        // Ticket cb8e3048: a CLI that is gone or broken has no working copy to keep: removing it cleans what is left
                        // (shims whose program is gone, its package folder, npm's staging folders) and succeeds.
                        let mut ins = inspect(&self.prefix, cmd, pkg);
                        // WIN-SANDBOX-REPAIR-1: a program that is there but fails `--version` reads broken in the report too, so
                        // removing it cleans what is left instead of refusing with "no private copy found".
                        if let (None, Some(p)) = (&ins.problem, ins.path.clone()) {
                            if self.version_of(&p, true) == Some(None) {
                                ins.leftovers = leftovers_in(p.parent().unwrap_or(Path::new("")), cmd, pkg);
                                ins.problem = Some(format!("`{cmd} --version` failed"));
                            }
                        }
                        if ins.path.is_none() || ins.problem.is_some() {
                            let n = remove_leftovers(&ins.leftovers).map_err(|e| Refusal::new(pf::HARNESS_INSTALL, format!("{id}: {e}")))?;
                            Self::note(&self.log, if n == 0 { format!("{id}: removed - nothing of it was left") } else { format!("{id}: removed what was left of it ({n} item(s))") });
                            removed.push(id.to_string());
                            continue;
                        }
                        // Only a copy the user's own install makes redundant; the only copy there is stays.
                        if find_user_cli(&self.prefix, cmd).is_none() {
                            return Err(Refusal::new(pf::HARNESS_INSTALL, format!("{id}: there is no other copy on this PC, so the app's own is kept")));
                        }
                        remove_private(&self.prefix, cmd, pkg).map_err(|e| Refusal::new(pf::HARNESS_INSTALL, format!("{id}: {e}")))?;
                        Self::note(&self.log, format!("{id}: removed the app's private copy"));
                        removed.push(id.to_string());
                    }
                    self.versions.lock().unwrap_or_else(|e| e.into_inner()).clear();
                    *self.snapshot.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    (self.on_changed)();
                    let mut e = Envelope::new(pf::HARNESS_INSTALL_RESULT, json!({ "started": false, "removed": removed }).to_string());
                    e.session_id = env.session_id.clone();
                    e.request_id = env.request_id.clone();
                    return Ok(vec![e]);
                }
                let (update, runtime, repair) = (req["update"].as_bool().unwrap_or(false), req["runtime"].as_bool().unwrap_or(false), req["repair"].as_bool().unwrap_or(false));
                self.start(ids, update, runtime, repair).map_err(|e| Refusal::new(pf::HARNESS_INSTALL, e))?;
                (pf::HARNESS_INSTALL_RESULT, json!({ "started": true }))
            }
            other => return Err(Refusal::new(other, "not a harness install frame")),
        };
        let mut e = Envelope::new(ty, data.to_string());
        e.session_id = env.session_id.clone();
        e.request_id = env.request_id.clone();
        Ok(vec![e])
    }
}

// ---- finding things ----

/// The PATH with the app's own tool dirs LAST: the user's own dirs (npm global, the native installer) always win, so a private
/// copy in `harness-tools` can never shadow the `claude` the user runs in a terminal.
fn path_with_prefix_last(cur: &std::ffi::OsStr, prefix_dirs: &[PathBuf]) -> std::ffi::OsString {
    let own = |d: &PathBuf| prefix_dirs.iter().any(|p| infantry_proc::user_path::same_dir(p, d));
    let dirs: Vec<PathBuf> = std::env::split_paths(cur).filter(|d| !own(d)).chain(prefix_dirs.iter().cloned()).collect();
    std::env::join_paths(dirs).unwrap_or_else(|_| cur.to_os_string())
}

fn prefix_dirs(prefix: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![prefix.to_path_buf()];
    if !cfg!(windows) {
        dirs.push(prefix.join("bin"));
    }
    dirs
}

/// Puts [prefix] on this process's PATH after the user's own dirs (the harnesses and every child they start inherit it).
fn add_to_path(prefix: &Path) {
    let cur = std::env::var_os("PATH").unwrap_or_default();
    let joined = path_with_prefix_last(&cur, &prefix_dirs(prefix));
    if joined != cur {
        std::env::set_var("PATH", joined);
    }
}

fn exts() -> &'static [&'static str] {
    if cfg!(windows) { &[".cmd", ".exe", ""] } else { &[""] }
}

/// The user's own copy (anywhere on PATH outside the app's tool folder), if there is one.
fn find_user_cli(prefix: &Path, cmd: &str) -> Option<PathBuf> {
    let own = prefix_dirs(prefix);
    let cur = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&cur)
        .filter(|d| !own.iter().any(|p| infantry_proc::user_path::same_dir(p, d)))
        .flat_map(|d| exts().iter().map(move |e| d.join(format!("{cmd}{e}"))))
        .find(|p| p.is_file())
}

/// The app's own copy (`<prefix>/<cmd>.cmd`), if there is one.
fn find_private_cli(prefix: &Path, cmd: &str) -> Option<PathBuf> {
    prefix_dirs(prefix).iter().flat_map(|d| exts().iter().map(move |e| d.join(format!("{cmd}{e}")))).find(|p| p.is_file())
}

/// The user's own copy first, then the app's own (a private copy is only ever the fallback).
fn find_cli(prefix: &Path, cmd: &str) -> Option<PathBuf> {
    find_user_cli(prefix, cmd).or_else(|| find_private_cli(prefix, cmd))
}

fn find_npm(prefix: &Path) -> Option<PathBuf> {
    find_user_cli(prefix, "npm").or_else(|| find_private_cli(prefix, "npm"))
}

// ---- what the files say (ticket cb8e3048) ----

/// What the files on disk say about one CLI, read without starting it.
#[derive(Debug, Default, Clone, PartialEq)]
struct Inspect {
    /// The command a launch runs (the first on PATH, the app's own copy last); None = there is none.
    path: Option<PathBuf>,
    /// Why it cannot run although traces of it are there; None = nothing the files show is wrong.
    problem: Option<String>,
    /// What a repair or an uninstall removes first: shims whose program is gone, the package folder of a CLI with no working
    /// command, npm's half-renamed staging folders. Never a working copy.
    leftovers: Vec<PathBuf>,
}

/// Every folder a command or its leftovers can be in: the PATH (the user's dirs) and the app's own tool folder.
fn search_dirs(prefix: &Path) -> Vec<PathBuf> {
    let cur = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for d in std::env::split_paths(&cur).chain(prefix_dirs(prefix)) {
        if !d.as_os_str().is_empty() && !dirs.iter().any(|x| infantry_proc::user_path::same_dir(x, &d)) {
            dirs.push(d);
        }
    }
    dirs
}

/// Whether [text] (a shim's script or a link's target) points into npm package [pkg].
fn names_package(text: &str, pkg: &str) -> bool {
    text.replace('\\', "/").contains(&format!("node_modules/{pkg}"))
}

/// The program an npm `.cmd` shim runs (`"%dp0%\node_modules\...\cli.js"`), when [path] is one.
fn shim_program(path: &Path) -> Option<PathBuf> {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd")) {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    infantry_harness::shim::shim_target(path, &text)
}

/// The npm global `node_modules` folders that sit with command folder [dir]: `<dir>/node_modules` (Windows prefix layout) and
/// `<dir>/../lib/node_modules` (Unix: `<prefix>/bin`).
fn module_roots(dir: &Path) -> Vec<PathBuf> {
    let mut v = vec![dir.join("node_modules")];
    if let Some(up) = dir.parent() {
        v.push(up.join("lib").join("node_modules"));
    }
    v
}

fn package_dir(root: &Path, pkg: &str) -> PathBuf {
    pkg.split('/').fold(root.to_path_buf(), |p, seg| p.join(seg))
}

/// npm's staging folders for [pkg] under [root] (`node_modules/@scope/.name-AbC123`): what an interrupted install leaves, and
/// what makes the next one fail with ENOTEMPTY.
fn staging_dirs(root: &Path, pkg: &str) -> Vec<PathBuf> {
    let dir = package_dir(root, pkg);
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name().map(|n| n.to_string_lossy().into_owned())) else { return Vec::new() };
    let lead = format!(".{name}-");
    std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(&lead) && e.path().is_dir())
        .map(|e| e.path())
        .collect()
}

/// The shim files of [cmd] in [dir] that point into [pkg] (`<cmd>.cmd`, `<cmd>.ps1`, `<cmd>`, or a link): npm writes all of them.
fn shims_of(dir: &Path, cmd: &str, pkg: &str) -> Vec<PathBuf> {
    [format!("{cmd}.cmd"), format!("{cmd}.ps1"), cmd.to_string()]
        .into_iter()
        .map(|n| dir.join(n))
        .filter(|f| match std::fs::symlink_metadata(f) {
            Ok(m) if m.file_type().is_symlink() => std::fs::read_link(f).is_ok_and(|t| names_package(&t.to_string_lossy(), pkg)),
            Ok(m) if m.is_file() => std::fs::read(f).is_ok_and(|b| names_package(&String::from_utf8_lossy(&b), pkg)),
            _ => false,
        })
        .collect()
}

/// What is left of [pkg] in command folder [dir] when its program is gone there: its shims, its package folder, npm's staging.
fn leftovers_in(dir: &Path, cmd: &str, pkg: &str) -> Vec<PathBuf> {
    let mut v = shims_of(dir, cmd, pkg);
    for root in module_roots(dir) {
        let pd = package_dir(&root, pkg);
        if pd.is_dir() {
            v.push(pd);
        }
        v.extend(staging_dirs(&root, pkg));
    }
    v
}

/// The state of CLI [cmd] (npm package [pkg]) from the files alone.
fn inspect(prefix: &Path, cmd: &str, pkg: &str) -> Inspect {
    let path = find_cli(prefix, cmd);
    let mut out = Inspect { path: path.clone(), ..Inspect::default() };
    match &path {
        Some(p) => {
            let dir = p.parent().unwrap_or(Path::new(""));
            if let Some(target) = shim_program(p).filter(|t| !t.exists()) {
                out.problem = Some(format!("{} is there but the program it runs is gone ({})", p.display(), target.display()));
                out.leftovers = leftovers_in(dir, cmd, pkg);
            } else if let Some(target) = shim_program(p).filter(|t| std::fs::metadata(t).is_ok_and(|m| m.is_file() && m.len() == 0)) {
                // WIN-SANDBOX-REPAIR-1: a program file cut to zero bytes is damaged, proven from the files (no process start), so a
                // session start is refused, Repair cleans it and Remove succeeds.
                out.problem = Some(format!("{} is there but the program it runs is empty ({})", p.display(), target.display()));
                out.leftovers = leftovers_in(dir, cmd, pkg);
            } else if cfg!(windows) && p.extension().is_none() && std::fs::read(p).is_ok_and(|b| b.starts_with(b"#!")) {
                // Only npm's sh shim is left (the `.cmd` was deleted): Windows cannot run it.
                out.problem = Some(format!("only {} is left, a shell script Windows cannot run", p.display()));
                out.leftovers = leftovers_in(dir, cmd, pkg);
            }
        }
        None => {
            let mut left: Vec<PathBuf> = Vec::new();
            for d in search_dirs(prefix) {
                // A link whose target is gone: `is_file` said no, but the link itself is there.
                let link = d.join(cmd);
                if std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) && !link.exists() {
                    left.push(link);
                }
                for f in leftovers_in(&d, cmd, pkg) {
                    if !left.contains(&f) {
                        left.push(f);
                    }
                }
            }
            if !left.is_empty() {
                let shown: Vec<String> = left.iter().take(3).map(|p| p.display().to_string()).collect();
                out.problem = Some(format!("its command is gone but the install left {}{}", shown.join(", "), if left.len() > 3 { ", ..." } else { "" }));
            }
            out.leftovers = left;
        }
    }
    out
}

/// Removes [paths] (files, links or folders). Returns how many were there.
fn remove_leftovers(paths: &[PathBuf]) -> Result<usize, String> {
    let mut n = 0;
    for p in paths {
        let Ok(m) = std::fs::symlink_metadata(p) else { continue };
        let r = if m.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
        r.map_err(|e| format!("cannot remove {}: {e}", p.display()))?;
        n += 1;
    }
    Ok(n)
}

/// The file a version probe of [path] reads: an npm shim's program, else the file itself.
fn stamp_of(path: &Path) -> Stamp {
    let file = shim_program(path).unwrap_or_else(|| path.to_path_buf());
    let m = std::fs::metadata(file).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// Removes the app's private copy of a CLI (its shims and its package folder). The user's own copy is never touched.
fn remove_private(prefix: &Path, cmd: &str, pkg: &str) -> Result<(), String> {
    let mut gone = false;
    for d in prefix_dirs(prefix) {
        for e in [".cmd", ".ps1", ".exe", ""] {
            let f = d.join(format!("{cmd}{e}"));
            if f.is_file() {
                std::fs::remove_file(&f).map_err(|e| format!("cannot remove {}: {e}", f.display()))?;
                gone = true;
            }
        }
    }
    let modules = if cfg!(windows) { prefix.join("node_modules") } else { prefix.join("lib").join("node_modules") };
    let dir = pkg.split('/').fold(modules, |p, seg| p.join(seg));
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("cannot remove {}: {e}", dir.display()))?;
        gone = true;
    }
    if gone { Ok(()) } else { Err("no private copy found".into()) }
}

fn read_version(path: &Path) -> Option<String> {
    let path = path.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = infantry_proc::command(&path).arg("--version").stdin(std::process::Stdio::null()).output().ok();
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(VERSION_TIMEOUT).ok()??;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).lines().map(str::trim).find(|l| !l.is_empty()).map(|l| l.split_whitespace().next().unwrap_or(l).to_string())
}

// ---- installing ----

fn run_install(prefix: &Path, log: &Arc<Mutex<Vec<String>>>, ids: &[String], update: bool, runtime: bool, repair: bool) {
    let note = |s: String| HarnessInstall::note(log, s);
    let mut npm = find_npm(prefix);
    // INFANTRY-LINUX-1: the app's own Node.js that does not start is no Node.js: it is put in place again (a line that runs).
    let own_node = prefix.join("bin").join("node");
    if cfg!(unix) && own_node.is_file() && npm.as_ref().is_some_and(|n| n.starts_with(prefix)) {
        if let Err(why) = node_starts(&own_node) {
            note(format!("[node] the Node.js in {} does not start ({why}); installing it again", prefix.display()));
            let _ = std::fs::remove_dir_all(prefix.join("lib").join("node_modules").join("npm"));
            npm = None;
        }
    }
    if npm.is_none() {
        match node_platform() {
            Some(platform) => match install_node(prefix, platform, &note, Some(log)) {
                Ok(()) => {
                    note("node: installed".into());
                    npm = find_npm(prefix);
                }
                Err(e) => {
                    note(format!("node: failed - {e}"));
                    return;
                }
            },
            None => {
                note(format!("node: failed - {NODE_MANUAL}"));
                return;
            }
        }
    }
    if runtime {
        if npm.is_some() && !log.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|l| l == "node: installed") {
            note("node: skipped - already installed".into());
        }
        return;
    }
    let Some(npm) = npm else {
        note("node: failed - npm was not found after the install".into());
        return;
    };
    let targets: Vec<&(&str, &str, &str, &str)> = KNOWN.iter().filter(|k| ids.is_empty() || ids.iter().any(|i| i == k.0)).collect();
    for (id, _, cmd, pkg) in targets {
        // Ticket cb8e3048: "already installed" means its command is there AND runs; a CLI whose files are there but broken is
        // repaired (its leftovers removed, npm run again), never skipped.
        let ins = inspect(prefix, cmd, pkg);
        let why = match (&ins.problem, &ins.path) {
            (Some(why), _) => Some(why.clone()),
            (None, Some(p)) if !update || repair => read_version(p).is_none().then(|| format!("`{cmd} --version` failed")),
            _ => None,
        };
        if !update && !repair && why.is_none() && ins.path.is_some() {
            note(format!("{id}: skipped - already installed"));
            continue;
        }
        let repairing = repair || why.is_some();
        if repairing {
            note(format!("[{id}] repairing: {}", why.unwrap_or_else(|| "reinstalling from scratch".into())));
            match remove_leftovers(&ins.leftovers) {
                Ok(0) => {}
                Ok(n) => note(format!("[{id}] removed {n} leftover(s): {}", ins.leftovers.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))),
                Err(e) => note(format!("[{id}] {e}; trying the install anyway")),
            }
        }
        note(format!("[{id}] npm install -g {pkg}"));
        match npm_install(&npm, prefix, pkg, log.clone()) {
            Ok(()) => {
                let after = inspect(prefix, cmd, pkg);
                match after.path.filter(|_| after.problem.is_none()).and_then(|p| read_version(&p)) {
                    Some(v) => note(format!("{id}: installed {v}{}", if repairing { " (repaired)" } else { "" })),
                    None => note(format!("{id}: failed - npm finished but {cmd} does not run")),
                }
            }
            Err(e) => note(format!("{id}: failed - {e}")),
        }
    }
}

fn npm_install(npm: &Path, prefix: &Path, pkg: &str, log_arc: Arc<Mutex<Vec<String>>>) -> Result<(), String> {
    // The user's own npm installs globally where the user's terminal looks (`%APPDATA%\npm`): the same `claude` they run themselves.
    // Only the app's own npm (it installed Node.js because the PC had none) uses the app's folder.
    let own_npm = npm.starts_with(prefix);
    let mut cmd = infantry_proc::command(npm);
    // --loglevel=http makes npm print each package it fetches, so there is a live line to show.
    cmd.args(["install", "-g", "--no-fund", "--no-audit", "--loglevel=http"]);
    if own_npm {
        let mut path = std::ffi::OsString::from(prefix.as_os_str());
        path.push(if cfg!(windows) { ";" } else { ":" });
        path.push(std::env::var_os("PATH").unwrap_or_default());
        cmd.arg("--prefix").arg(prefix).env("PATH", path);
    }
    let mut child = cmd
        .arg(format!("{pkg}@latest"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start npm: {e}"))?;
    let tail: Arc<Mutex<Vec<String>>> = Arc::default();
    let log_live = log_arc;
    let mut readers = Vec::new();
    for stream in [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)].into_iter().flatten() {
        let (tail, log) = (tail.clone(), log_live.clone());
        readers.push(std::thread::spawn(move || {
            for line in std::io::BufRead::lines(std::io::BufReader::new(stream)).map_while(Result::ok) {
                let line = line.trim().to_string();
                if line.is_empty() {
                    continue;
                }
                // The latest npm line, live (the owner sees it moving); the last few are kept for an error.
                HarnessInstall::live(&log, NPM_LIVE, format!("{NPM_LIVE}{}", shown_npm(&line)));
                let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
                t.push(line);
                let n = t.len();
                if n > 20 {
                    t.drain(..n - 20);
                }
            }
        }));
    }
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > NPM_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(300)),
            Err(e) => return Err(format!("waiting for npm failed: {e}")),
        }
    };
    for r in readers {
        let _ = r.join();
    }
    let t = tail.lock().unwrap_or_else(|e| e.into_inner());
    match status {
        Some(s) if s.success() => Ok(()),
        Some(s) => Err(format!("npm exited with {} ({})", s.code().map_or("a signal".into(), |c| c.to_string()), t.last().cloned().unwrap_or_default())),
        None => Err(format!("npm timed out after {}s", NPM_TIMEOUT.as_secs())),
    }
}

// ---- Node.js ----

/// `win-x64` / `win-arm64` (zip) or `linux-x64` / `linux-arm64` (tar.gz); None = no automatic install on this machine.
fn node_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("win-x64"),
        ("windows", "aarch64") => Some("win-arm64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        _ => None,
    }
}

/// The nodejs.org archive of [version] for [platform]: (file name, the key `index.json` lists it under). Windows ships a zip;
/// Linux the tar.gz (every SHASUMS256.txt lists it, and a slim image needs no xz to unpack it).
fn node_archive(version: &str, platform: &str) -> (String, String) {
    if platform.starts_with("win-") {
        (format!("node-{version}-{platform}.zip"), format!("{platform}-zip"))
    } else {
        (format!("node-{version}-{platform}.tar.gz"), platform.to_string())
    }
}

/// npm's http lines are long (`http fetch GET 200 https://registry.npmjs.org/x 123ms`): cut for one live line.
fn shown_npm(line: &str) -> String {
    line.chars().take(160).collect()
}

/// `12.3 of 40.1 MB (31%)` for a download in progress.
fn download_text(done: u64, total: Option<u64>) -> String {
    let mb = |b: u64| format!("{:.1}", b as f64 / 1_048_576.0);
    match total.filter(|t| *t > 0) {
        Some(t) => format!("{} of {} MB ({}%)", mb(done), mb(t), (done.min(t) * 100) / t),
        None => format!("{} MB", mb(done)),
    }
}

fn http_get(url: &str) -> Result<Vec<u8>, String> {
    http_get_with(url, &|_, _| {})
}

fn http_get_with(url: &str, progress: &dyn Fn(u64, Option<u64>)) -> Result<Vec<u8>, String> {
    // ureq is built with only the native-tls feature, which is not a default backend: without an explicit connector every
    // https call fails "no TLS backend is configured" (Windows Sandbox run 6: the wizard's Node step never downloaded).
    let tls = native_tls::TlsConnector::new().map_err(|e| format!("no TLS for {url}: {e}"))?;
    let agent = ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(120))
        .build();
    let resp = agent.get(url).call().map_err(|e| format!("could not reach {url}: {e}"))?;
    let total = resp.header("Content-Length").and_then(|v| v.parse::<u64>().ok());
    let mut reader = resp.into_reader();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    let mut last = 0u64;
    loop {
        let n = reader.read(&mut chunk).map_err(|e| format!("download of {url} failed: {e}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        // About every 512 KB, not per chunk: a log line is rewritten, a frame can follow.
        if buf.len() as u64 - last >= 524_288 {
            last = buf.len() as u64;
            progress(last, total);
        }
    }
    progress(buf.len() as u64, total);
    Ok(buf)
}

/// The newest release of each LTS line in nodejs.org's `index.json` (its order, newest first) that ships a [platform] archive.
fn lts_lines(index: &str, platform: &str) -> Vec<String> {
    let want = node_archive("", platform).1;
    let Ok(releases) = serde_json::from_str::<Value>(index) else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for r in releases.as_array().into_iter().flatten() {
        let has = r["files"].as_array().is_some_and(|f| f.iter().any(|x| x.as_str() == Some(want.as_str())));
        let Some(v) = r["version"].as_str().filter(|_| has && r["lts"].is_string()) else { continue };
        let well_formed = v.starts_with('v') && v[1..].split('.').count() == 3 && v[1..].split('.').all(|p| p.parse::<u32>().is_ok());
        let line = |v: &str| v.split('.').next().unwrap_or_default().to_string();
        if well_formed && !out.iter().any(|o| line(o) == line(v)) {
            out.push(v.to_string());
        }
    }
    out
}

/// Whether the program [node] starts on this machine; the reason in plain words when it does not (a Linux server without a system
/// library the official build links to, as `libatomic.so.1`).
fn node_starts(node: &Path) -> Result<(), String> {
    let out = infantry_proc::command(node).arg("--version").stdin(std::process::Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    Err(match missing_library(&err) {
        Some(lib) => format!("this computer lacks the system library {lib}"),
        None => err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it ended with an error").to_string(),
    })
}

/// The library a dynamic linker's message names (`error while loading shared libraries: <lib>: cannot open ...`).
fn missing_library(err: &str) -> Option<&str> {
    let rest = err.split("error while loading shared libraries: ").nth(1)?;
    rest.split(':').next().map(str::trim).filter(|l| !l.is_empty())
}

/// The hex hash SHASUMS256.txt gives [file] (`<hash>  <file>` lines).
fn sha_for(sums: &str, file: &str) -> Option<String> {
    sums.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).find(|p| p.len() == 2 && p[1] == file).map(|p| p[0].to_string()).filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
}

fn install_node(prefix: &Path, platform: &str, note: &dyn Fn(String), live: Option<&Mutex<Vec<String>>>) -> Result<(), String> {
    std::fs::create_dir_all(prefix).map_err(|e| format!("cannot create {}: {e}", prefix.display()))?;
    let work = prefix.join(".node-download");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("cannot create {}: {e}", work.display()))?;
    let result = (|| {
        note("[node] looking up the current Node.js LTS release".into());
        let index = String::from_utf8_lossy(&http_get(&format!("{DIST_BASE}/index.json"))?).to_string();
        let versions = lts_lines(&index, platform);
        if versions.is_empty() {
            return Err(format!("nodejs.org lists no LTS release for {platform}"));
        }
        let mut last = String::new();
        for version in versions.iter().take(NODE_LINES_TRIED) {
            match place_node(prefix, &work, version, platform, note, live)? {
                None => return Ok(()),
                Some(why) => {
                    note(format!("[node] Node.js {version} does not start here: {why}"));
                    last = why;
                }
            }
        }
        Err(format!("Node.js does not start on this computer: {last}. Ask whoever looks after it to install what is missing, then press Install again"))
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// Downloads Node.js [version] and unpacks it into [prefix]. `Some(reason)` = the download is fine but that Node.js does not start on
/// this machine, and nothing was put into [prefix].
fn place_node(prefix: &Path, work: &Path, version: &str, platform: &str, note: &dyn Fn(String), live: Option<&Mutex<Vec<String>>>) -> Result<Option<String>, String> {
    let (zip_name, _) = node_archive(version, platform);
    let sums = String::from_utf8_lossy(&http_get(&format!("{DIST_BASE}/{version}/SHASUMS256.txt"))?).to_string();
    let want = sha_for(&sums, &zip_name).ok_or_else(|| format!("the Node.js checksums do not list {zip_name}"))?;
    note(format!("{NODE_DOWNLOAD}{zip_name}"));
    let bytes = http_get_with(&format!("{DIST_BASE}/{version}/{zip_name}"), &|done, total| {
        if let Some(live) = live {
            HarnessInstall::live(live, NODE_DOWNLOAD, format!("{NODE_DOWNLOAD}{zip_name}: {}", download_text(done, total)));
        }
    })?;
    let got = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>();
    if !got.eq_ignore_ascii_case(&want) {
        return Err("the Node.js download does not match its checksum".to_string());
    }
    let zip = work.join(&zip_name);
    std::fs::write(&zip, &bytes).map_err(|e| format!("cannot write the download: {e}"))?;
    // A Linux server may lack a library the build links to: the program alone is unpacked and started first.
    if !platform.starts_with("win-") {
        let trial = work.join(version);
        std::fs::create_dir_all(&trial).map_err(|e| format!("cannot create {}: {e}", trial.display()))?;
        let member = format!("{}/bin/node", zip_name.trim_end_matches(".tar.gz"));
        unpack(&zip, &trial, &[&member])?;
        if let Err(why) = node_starts(&trial.join("bin").join("node")) {
            return Ok(Some(why));
        }
    }
    note(format!("[node] unpacking into {}", prefix.display()));
    unpack(&zip, prefix, &[])?;
    let (node, npm) = if platform.starts_with("win-") { (prefix.join("node.exe"), prefix.join("npm.cmd")) } else { (prefix.join("bin").join("node"), prefix.join("bin").join("npm")) };
    if !node.is_file() || !npm.exists() {
        return Err(format!("the Node.js archive did not contain {} and {}", node.file_name().unwrap_or_default().to_string_lossy(), npm.file_name().unwrap_or_default().to_string_lossy()));
    }
    note(format!("[node] Node.js {version} is ready"));
    Ok(None)
}

/// Unpacks [archive] (only [members] when given) into [dir]. bsdtar ships with Windows 10+ and reads zip; tar reads the Linux tar.gz;
/// --strip-components drops the top folder.
fn unpack(archive: &Path, dir: &Path, members: &[&str]) -> Result<(), String> {
    let out = infantry_proc::command("tar").arg("-xf").arg(archive).arg("-C").arg(dir).args(["--strip-components", "1"]).args(members).output().map_err(|e| format!("cannot run tar: {e}"))?;
    if !out.status.success() {
        return Err(format!("unpacking failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;


    fn first_lts(index: &str, platform: &str) -> Option<String> {
        lts_lines(index, platform).into_iter().next()
    }

    /// INFANTRY-LINUX-1: the lines an install falls back to when the newest one does not start, one release per line.
    #[test]
    fn each_lts_line_is_offered_once_newest_first() {
        let idx = r#"[{"version":"v26.15.0","lts":"A","files":["linux-x64"]},{"version":"v26.14.0","lts":"A","files":["linux-x64"]},
            {"version":"v25.1.0","lts":false,"files":["linux-x64"]},{"version":"v24.24.0","lts":"B","files":["linux-x64"]},
            {"version":"v24.23.0","lts":"B","files":["linux-x64"]},{"version":"v22.9.0","lts":"C","files":["win-x64-zip"]}]"#;
        assert_eq!(lts_lines(idx, "linux-x64"), vec!["v26.15.0", "v24.24.0"]);
    }

    #[test]
    fn a_missing_system_library_is_named() {
        let err = "node: error while loading shared libraries: libatomic.so.1: cannot open shared object file: No such file or directory";
        assert_eq!(missing_library(err), Some("libatomic.so.1"));
        assert_eq!(missing_library("Segmentation fault"), None);
    }

    /// A Node.js that does not start is never called ready, and says which library is missing.
    #[cfg(unix)]
    #[test]
    fn a_node_that_does_not_start_says_why() {
        let dir = std::env::temp_dir().join(format!("infantry-node-starts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = script(&dir, "bad", "#!/bin/sh\necho 'node: error while loading shared libraries: libx.so.1: cannot open shared object file' >&2; exit 127");
        let good = script(&dir, "good", "#!/bin/sh\necho v24.0.0");
        assert_eq!(node_starts(&bad).unwrap_err(), "this computer lacks the system library libx.so.1");
        assert_eq!(node_starts(&good), Ok(()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_newest_lts_with_a_zip_is_picked() {
        let idx = r#"[{"version":"v25.1.0","lts":false,"files":["win-x64-zip"]},
            {"version":"v24.11.0","lts":"Krypton","files":["win-x64-zip","win-arm64-zip"]},
            {"version":"v22.1.0","lts":"Jod","files":["win-x64-zip"]}]"#;
        assert_eq!(first_lts(idx, "win-x64").as_deref(), Some("v24.11.0"));
        assert_eq!(first_lts(idx, "win-ia32"), None);
        assert_eq!(first_lts("not json", "win-x64"), None);
    }

    #[test]
    fn linux_node_url_and_checksum_come_from_the_shasums_file() {
        let idx = r#"[{"version":"v25.1.0","lts":false,"files":["linux-x64"]},
            {"version":"v24.11.0","lts":"Krypton","files":["linux-x64","linux-arm64","win-x64-zip"]},
            {"version":"v22.1.0","lts":"Jod","files":["linux-x64"]}]"#;
        assert_eq!(first_lts(idx, "linux-arm64").as_deref(), Some("v24.11.0"));
        assert_eq!(first_lts(idx, "linux-x64").as_deref(), Some("v24.11.0"));
        assert_eq!(first_lts(idx, "linux-s390x"), None);
        let (name, key) = node_archive("v24.11.0", "linux-x64");
        assert_eq!((name.as_str(), key.as_str()), ("node-v24.11.0-linux-x64.tar.gz", "linux-x64"));
        assert_eq!(node_archive("v24.11.0", "win-x64"), ("node-v24.11.0-win-x64.zip".to_string(), "win-x64-zip".to_string()));
        let (h1, h2) = ("1".repeat(64), "2".repeat(64));
        let sums = format!("{h1}  node-v24.11.0-linux-arm64.tar.gz
{h2}  node-v24.11.0-linux-x64.tar.gz
{h1}  node-v24.11.0-linux-x64.tar.xz");
        assert_eq!(sha_for(&sums, &name).as_deref(), Some(h2.as_str()));
        assert_eq!(format!("{DIST_BASE}/v24.11.0/{name}"), "https://nodejs.org/dist/v24.11.0/node-v24.11.0-linux-x64.tar.gz");
    }

    #[test]
    fn a_progress_line_is_rewritten_in_place_and_a_download_reads_as_percent() {
        let log: Mutex<Vec<String>> = Mutex::default();
        HarnessInstall::note(&log, "[claude] npm install -g x");
        HarnessInstall::live(&log, NPM_LIVE, "[npm] http fetch one");
        HarnessInstall::live(&log, NPM_LIVE, "[npm] http fetch two");
        assert_eq!(*log.lock().unwrap(), vec!["[claude] npm install -g x".to_string(), "[npm] http fetch two".to_string()]);
        assert_eq!(download_text(10_485_760, Some(41_943_040)), "10.0 of 40.0 MB (25%)");
        assert_eq!(download_text(1_048_576, None), "1.0 MB");
    }

    #[test]
    fn a_checksum_is_read_by_file_name_and_must_be_64_hex() {
        let h = "a".repeat(64);
        let sums = format!("{h}  node-v1.0.0-win-x64.zip\n{}  node-v1.0.0-linux.tar.gz\nbad  x", "b".repeat(64));
        assert_eq!(sha_for(&sums, "node-v1.0.0-win-x64.zip").as_deref(), Some(h.as_str()));
        assert_eq!(sha_for(&sums, "x"), None);
        assert_eq!(sha_for(&sums, "missing.zip"), None);
    }

    #[test]
    fn a_status_lists_every_known_harness_and_refuses_an_unknown_id() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("inf-hi-{}", std::process::id()));
        let u = HarnessInstall::new(&dir, Arc::new(|| {}), Arc::new(|| {}));
        let r = u.report();
        assert_eq!(r["harnesses"].as_array().unwrap().len(), KNOWN.len());
        assert_eq!(r["busy"], false);
        let bus = infantry_core::bus::EventBus::default();
        let ctx = FrameCtx { conn_id: 1, owner: true, bus };
        let e = Envelope::new(pf::HARNESS_INSTALL, json!({"ids":["nope"]}).to_string());
        assert!(u.handle(&e, &ctx).unwrap_err().0.contains("unknown harness"));
    }

    /// INSTALL-PROGRESS-2: while a harness installs, the status says busy and carries the live `[npm]` line; the start is acked at once.
    #[test]
    fn a_harness_install_reports_busy_and_a_live_npm_line_while_it_runs() {
        // The user's own npm now wins over the app's: with the machine's PATH this test would run the REAL npm. Only the fake one is on PATH.
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before = std::env::var_os("PATH");
        std::env::set_var("PATH", "");
        let dir = std::env::temp_dir().join(format!("inf-hi-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The app's own tool folder (`<state>/harness-tools`) is where the install looks once PATH is empty.
        let prefix = dir.join("harness-tools");
        let fake = if cfg!(windows) { prefix.join("npm.cmd") } else { prefix.join("bin/npm") };
        std::fs::create_dir_all(fake.parent().unwrap()).unwrap();
        let body = if cfg!(windows) { "@echo off
echo npm http fetch GET 200 https://registry.npmjs.org/x 12ms 1>&2
%SystemRoot%\\System32\\ping.exe -n 4 127.0.0.1 >nul
exit /b 1
" } else { "#!/bin/sh
echo npm http fetch GET 200 https://registry.npmjs.org/x 12ms >&2
/bin/sleep 3
exit 1
" };
        std::fs::write(&fake, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let u = HarnessInstall::new(&dir, Arc::new(|| {}), Arc::new(|| {}));
        // `new` (and each report) merges the registry PATH back in, which would bring the machine's real npm (CI runners have
        // Node.js) ahead of the fake one. Clear PATH again after `new` and arm the refresh throttle with no dirs.
        std::env::set_var("PATH", "");
        infantry_proc::user_path::refresh_with(Vec::new, true);
        let ctx = FrameCtx { conn_id: 1, owner: true, bus: infantry_core::bus::EventBus::default() };
        let ack = u.handle(&Envelope::new(pf::HARNESS_INSTALL, json!({"ids":["claude"],"update":true}).to_string()), &ctx).unwrap();
        assert_eq!(ack[0].r#type, pf::HARNESS_INSTALL_RESULT);
        let t0 = Instant::now();
        let r0 = u.report();
        assert!(t0.elapsed() < Duration::from_secs(2), "a status while busy must not probe CLIs: {:?}", t0.elapsed());
        assert_eq!(r0["busy"], true, "busy straight after the ack");
        let deadline = Instant::now() + Duration::from_secs(10);
        // PATH is process-wide: once the install has picked its npm (the "[claude] npm install" line), give it back at once
        // so tests running alongside that start git or other CLIs still find them.
        while !u.report()["log"].as_array().unwrap().iter().any(|l| l.as_str().is_some_and(|l| l.starts_with("[claude] npm install"))) {
            assert!(Instant::now() < deadline, "the install never reached npm: {:?}", u.report()["log"]);
            std::thread::sleep(Duration::from_millis(10));
        }
        restore_path(before.clone());
        loop {
            let r = u.report();
            let log: Vec<String> = r["log"].as_array().unwrap().iter().filter_map(|v| v.as_str().map(String::from)).collect();
            if log.iter().any(|l| l.starts_with("[npm] ") && l.contains("registry.npmjs.org")) {
                assert_eq!(r["busy"], true, "the npm line is seen while busy");
                break;
            }
            assert!(Instant::now() < deadline, "no [npm] line in {log:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
        while u.report()["busy"] == true {
            assert!(Instant::now() < deadline + Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(100));
        }
        restore_path(before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// A CLI that prints a version (runnable on Unix too: ticket cb8e3048 makes "installed" mean "it runs").
    fn fake_cli(dir: &Path, name: &str) -> PathBuf {
        script(dir, name, if cfg!(windows) { "@echo 1.0.0\r\n" } else { "#!/bin/sh\necho 1.0.0\n" })
    }

    /// `<dir>/<name>` (`.cmd` on Windows) with [body], executable.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let f = dir.join(if cfg!(windows) { format!("{name}.cmd") } else { name.to_string() });
        std::fs::write(&f, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        f
    }

    const BROKEN: &str = if cfg!(windows) { "@exit /b 1\r\n" } else { "#!/bin/sh\nexit 1\n" };
    const CLAUDE_PKG: &str = "@anthropic-ai/claude-code";

    /// A sandbox: `<root>/npm` is the only PATH dir (the registry merge disarmed), `<root>/harness-tools` the app's folder.
    struct Sandbox {
        root: PathBuf,
        bin: PathBuf,
        before: Option<std::ffi::OsString>,
    }

    impl Sandbox {
        fn new(tag: &str) -> Sandbox {
            let root = std::env::temp_dir().join(format!("inf-hi-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            // Unix npm layout: `<prefix>/bin/<cmd>` links into `<prefix>/lib/node_modules`; Windows: `<prefix>/<cmd>.cmd` + `<prefix>/node_modules`.
            let bin = if cfg!(windows) { root.join("npm") } else { root.join("npm").join("bin") };
            std::fs::create_dir_all(&bin).unwrap();
            let before = std::env::var_os("PATH");
            Self::pin(&bin);
            Sandbox { root, bin, before }
        }
        fn pin(bin: &Path) {
            std::env::set_var("PATH", bin);
            infantry_proc::user_path::refresh_with(Vec::new, true);
        }
        fn prefix(&self) -> PathBuf {
            self.root.join("harness-tools")
        }
        fn install(&self) -> Arc<HarnessInstall> {
            let u = HarnessInstall::new(&self.root, Arc::new(|| {}), Arc::new(|| {}));
            Self::pin(&self.bin); // `new` merges the registry PATH back in (the machine's real CLIs): take it out again
            u
        }
        fn modules(&self) -> PathBuf {
            if cfg!(windows) { self.bin.join("node_modules") } else { self.bin.parent().unwrap().join("lib").join("node_modules") }
        }
        /// npm's layout for claude: the package folder with its `cli.js`, and the shims that run it.
        fn npm_claude(&self) -> PathBuf {
            let pkg = package_dir(&self.modules(), CLAUDE_PKG);
            std::fs::create_dir_all(&pkg).unwrap();
            std::fs::write(pkg.join("cli.js"), "console.log('2.0.0')").unwrap();
            if cfg!(windows) {
                std::fs::write(self.bin.join("claude.cmd"), "@ECHO off\r\n\"%_prog%\"  \"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\cli.js\" %*\r\n").unwrap();
                std::fs::write(self.bin.join("claude.ps1"), "& \"node$exe\"  \"$basedir/node_modules/@anthropic-ai/claude-code/cli.js\" $args").unwrap();
                std::fs::write(self.bin.join("claude"), "#!/bin/sh\nexec node  \"$basedir/node_modules/@anthropic-ai/claude-code/cli.js\" \"$@\"\n").unwrap();
            } else {
                #[cfg(unix)]
                std::os::unix::fs::symlink("../lib/node_modules/@anthropic-ai/claude-code/cli.js", self.bin.join("claude")).unwrap();
            }
            pkg
        }
        fn row(&self, r: &Value) -> Value {
            r["harnesses"].as_array().unwrap().iter().find(|h| h["id"] == "claude").unwrap().clone()
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            restore_path(self.before.take());
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn owner_ctx() -> FrameCtx {
        FrameCtx { conn_id: 1, owner: true, bus: infantry_core::bus::EventBus::default() }
    }

    /// Ticket cb8e3048: a CLI that stops running reads broken (not a cached "installed"), and Install repairs it instead of skipping.
    #[test]
    fn a_cli_that_stops_running_reads_broken_and_install_runs_npm_again() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let sb = Sandbox::new("broken");
        let cli = script(&sb.bin, "claude", if cfg!(windows) { "@echo 2.0.0\r\n" } else { "#!/bin/sh\necho 2.0.0\n" });
        let u = sb.install();
        let ok = sb.row(&u.report());
        assert_eq!((ok["state"].as_str(), ok["installedVersion"].as_str(), ok["repair"].as_bool()), (Some("installed"), Some("2.0.0"), Some(false)), "{ok}");
        script(&sb.bin, "claude", BROKEN);
        let bad = sb.row(&u.report());
        assert_eq!((bad["state"].as_str(), bad["repair"].as_bool()), (Some("broken"), Some(true)), "{bad}");
        assert!(bad["problem"].as_str().unwrap().contains("--version"), "{bad}");
        // The served answer (files + the probe cache) shows it too, with no probe on the caller's thread.
        assert_eq!(sb.row(&u.status_report())["state"], "broken");
        // A plain Install no longer says "skipped - already installed": it repairs (the fake npm fails, so the line is a failure).
        script(&sb.bin, "npm", BROKEN);
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        run_install(&sb.prefix(), &log, &["claude".to_string()], false, false, false);
        let l = log.lock().unwrap().clone();
        assert!(l.iter().any(|x| x.starts_with("[claude] repairing: ")), "{l:?}");
        assert!(l.iter().any(|x| x.starts_with("claude: failed - npm exited")), "{l:?}");
        assert!(!l.iter().any(|x| x.contains("skipped")), "{l:?}");
        drop(cli);
    }

    /// Ticket cb8e3048: a deleted CLI reads missing at once in the served status (no 5-minute stale snapshot).
    #[test]
    fn a_deleted_cli_reads_missing_at_once() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let sb = Sandbox::new("deleted");
        let cli = fake_cli(&sb.bin, "claude");
        let u = sb.install();
        let t = Instant::now();
        while u.snapshot.lock().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(20), "the warm-up probe never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(sb.row(&u.status_report())["state"], "installed");
        std::fs::remove_file(&cli).unwrap();
        let r = sb.row(&u.status_report());
        assert_eq!((r["state"].as_str(), r["path"].is_null()), (Some("missing"), true), "{r}");
        assert!(u.launch_problem("claude").unwrap().contains("not installed"), "a start is refused in plain words");
        assert_eq!(u.launch_problem("stub"), None, "an id the installer does not know is not its business");
    }

    /// Ticket cb8e3048: npm's shims left behind with the package folder deleted read broken; a start is refused pointing at Repair;
    /// Uninstall cleans what is left (shims, staging folder) and succeeds, after which it reads missing.
    #[test]
    fn a_deleted_npm_package_reads_broken_and_uninstall_cleans_its_leftovers() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let sb = Sandbox::new("leftover");
        let pkg = sb.npm_claude();
        let u = sb.install();
        // A whole install: the files show nothing wrong (the fake shim cannot really run node, so no probe here).
        assert_eq!(inspect(&sb.prefix(), "claude", CLAUDE_PKG), Inspect { path: Some(sb.bin.join(if cfg!(windows) { "claude.cmd" } else { "claude" })), ..Inspect::default() });
        assert_eq!(u.launch_problem("claude"), None);
        std::fs::remove_dir_all(&pkg).unwrap();
        let staging = package_dir(&sb.modules(), "@anthropic-ai/.claude-code-AbC123");
        std::fs::create_dir_all(&staging).unwrap();
        let r = sb.row(&u.status_report());
        assert_eq!((r["state"].as_str(), r["repair"].as_bool()), (Some("broken"), Some(true)), "{r}");
        let why = u.launch_problem("claude").unwrap();
        assert!(why.contains("broken") && why.contains("Repair"), "{why}");
        let ins = inspect(&sb.prefix(), "claude", CLAUDE_PKG);
        assert!(ins.leftovers.contains(&staging), "{:?}", ins.leftovers);
        let ack = u.handle(&Envelope::new(pf::HARNESS_INSTALL, json!({"remove": ["claude"]}).to_string()), &owner_ctx()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&ack[0].data).unwrap()["removed"], json!(["claude"]));
        assert!(!staging.exists());
        assert!(std::fs::symlink_metadata(sb.bin.join("claude")).is_err(), "the shim that ran nothing is gone");
        if cfg!(windows) {
            assert!(!sb.bin.join("claude.cmd").exists() && !sb.bin.join("claude.ps1").exists());
        }
        let after = sb.row(&u.status_report());
        assert_eq!(after["state"], "missing", "{after}");
        // A second uninstall of a CLI with nothing left still succeeds.
        assert!(u.handle(&Envelope::new(pf::HARNESS_INSTALL, json!({"remove": ["claude"]}).to_string()), &owner_ctx()).is_ok());
    }

    /// WIN-SANDBOX-REPAIR-1: a program file cut to zero bytes reads broken from the files alone, a start is refused pointing at
    /// Repair, and Remove cleans it up (it used to answer "no private copy found"). Windows only: the `.cmd` shim names the program.
    #[cfg(windows)]
    #[test]
    fn a_truncated_program_reads_broken_and_remove_succeeds() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let sb = Sandbox::new("truncated");
        let pkg = sb.npm_claude();
        let u = sb.install();
        std::fs::write(pkg.join("cli.js"), "").unwrap();
        let r = sb.row(&u.status_report());
        assert_eq!(r["state"], "broken", "{r}");
        let why = u.launch_problem("claude").unwrap();
        assert!(why.contains("empty") && why.contains("Repair"), "{why}");
        assert!(u.handle(&Envelope::new(pf::HARNESS_INSTALL, json!({"remove": ["claude"]}).to_string()), &owner_ctx()).is_ok());
        assert_eq!(sb.row(&u.status_report())["state"], "missing");
    }

    /// Ticket cb8e3048: Repair with a fake installer: the leftovers go first, npm runs, the CLI is back; repair=true reinstalls even a
    /// working CLI, and a plain install of a working one is still skipped.
    #[test]
    fn repair_removes_the_leftovers_and_reinstalls() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let sb = Sandbox::new("repair");
        let pkg = sb.npm_claude();
        std::fs::remove_dir_all(&pkg).unwrap();
        // The fake npm "installs" claude: it writes a claude that prints 9.9.9 next to itself.
        let npm_body = if cfg!(windows) {
            "@echo off\r\n> \"%~dp0claude.cmd\" echo @echo 9.9.9\r\nexit /b 0\r\n".to_string()
        } else {
            "#!/bin/sh\nd=$(dirname \"$0\")\nprintf '#!/bin/sh\\necho 9.9.9\\n' > \"$d/claude\"\nchmod +x \"$d/claude\"\n".to_string()
        };
        script(&sb.bin, "npm", &npm_body);
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        run_install(&sb.prefix(), &log, &["claude".to_string()], false, false, true);
        let l = log.lock().unwrap().clone();
        assert!(l.iter().any(|x| x.starts_with("[claude] repairing: ") && x.contains("gone")), "{l:?}");
        assert!(l.iter().any(|x| x.starts_with("[claude] removed ")), "{l:?}");
        assert_eq!(l.last().map(String::as_str), Some("claude: installed 9.9.9 (repaired)"), "{l:?}");
        let u = sb.install();
        assert_eq!(sb.row(&u.report())["state"], "installed");
        assert_eq!(u.launch_problem("claude"), None);
        // A plain install of a CLI that works: nothing to do. Repair: npm runs again anyway.
        log.lock().unwrap().clear();
        run_install(&sb.prefix(), &log, &["claude".to_string()], false, false, false);
        assert_eq!(*log.lock().unwrap(), vec!["claude: skipped - already installed".to_string()]);
        log.lock().unwrap().clear();
        run_install(&sb.prefix(), &log, &["claude".to_string()], false, false, true);
        let l = log.lock().unwrap().clone();
        assert!(l.contains(&"[claude] repairing: reinstalling from scratch".to_string()) && l.last().is_some_and(|x| x.ends_with("(repaired)")), "{l:?}");
    }

    fn restore_path(before: Option<std::ffi::OsString>) {
        match before {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
    }

    /// Ticket 40cb6e84: the app's tool folder goes AFTER the user's dirs, so a private copy can never shadow the user's install.
    #[test]
    fn the_app_tool_dir_comes_after_the_users_dirs() {
        let prefix = PathBuf::from("/app/harness-tools");
        let cur = std::env::join_paths(["/app/harness-tools", "/usr/a", "/usr/b"]).unwrap();
        let out = path_with_prefix_last(&cur, &[prefix.clone()]);
        let dirs: Vec<PathBuf> = std::env::split_paths(&out).collect();
        assert_eq!(dirs.first(), Some(&PathBuf::from("/usr/a")));
        let pos = |d: &PathBuf| dirs.iter().position(|x| x == d).unwrap();
        assert!(pos(&prefix) > pos(&PathBuf::from("/usr/b")), "{dirs:?}");
        assert_eq!(dirs.iter().filter(|d| **d == prefix).count(), 1);
    }

    /// Ticket 40cb6e84: with the process PATH stripped, the user's registry dirs bring the npm dir's `codex` back, and it wins over a private copy.
    #[test]
    fn detection_finds_the_users_npm_dir_with_the_process_path_stripped() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("inf-hi-det-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (npm_dir, prefix) = (root.join("npm"), root.join("harness-tools"));
        let user = fake_cli(&npm_dir, "codex");
        let private = fake_cli(&prefix, "codex");
        let before = std::env::var_os("PATH");
        std::env::set_var("PATH", "");
        assert_eq!(find_cli(&prefix, "codex"), Some(private), "stripped PATH: only the private copy is seen");
        infantry_proc::user_path::refresh_with(|| vec![npm_dir.clone()], true);
        add_to_path(&prefix);
        assert_eq!(find_cli(&prefix, "codex"), Some(user));
        let dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect();
        assert!(dirs.iter().position(|d| *d == npm_dir) < dirs.iter().position(|d| *d == prefix));
        restore_path(before);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Ticket 40cb6e84: the wizard installs nothing for a tool the user already has; a private copy is removable only then.
    #[test]
    fn the_wizard_skips_a_tool_the_user_has_and_removes_only_a_redundant_private_copy() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("inf-hi-skip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (user_dir, prefix) = (root.join("npm"), root.join("harness-tools"));
        fake_cli(&user_dir, "npm");
        fake_cli(&user_dir, "codex");
        let private = fake_cli(&prefix, "claude");
        let before = std::env::var_os("PATH");
        std::env::set_var("PATH", &user_dir);
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        run_install(&prefix, &log, &["codex".to_string()], false, false, false);
        assert_eq!(*log.lock().unwrap(), vec!["codex: skipped - already installed".to_string()]);
        let u = HarnessInstall::new(&root, Arc::new(|| {}), Arc::new(|| {}));
        std::env::set_var("PATH", &user_dir);
        assert!(u.report()["harnesses"][0]["privateCopy"].is_null(), "the only claude there is stays");
        fake_cli(&user_dir, "claude");
        assert_eq!(u.report()["harnesses"][0]["privateCopy"], private.display().to_string());
        remove_private(&prefix, "claude", "@anthropic-ai/claude-code").unwrap();
        assert!(!private.exists());
        restore_path(before);
        let _ = std::fs::remove_dir_all(&root);
    }
}
