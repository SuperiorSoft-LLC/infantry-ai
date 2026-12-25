// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! WALL-OFF-1: the wall is OFF by default and ON only for a chat the owner chose.
//!
//! * The switch is the owner-only setting [`WALL_KEY`] at session scope. `wall_set` / `wall_get` are the one door the app
//!   and the CLI use; an agent connection holds no owner credential and is refused.
//! * [`WallBook`] remembers, per session, which folders the wall labelled that no one had labelled before, so turning the
//!   wall off (or the chat ending) takes exactly those labels away again, unless another walled chat still uses the folder.
//! * [`WallLog`] is a readable file under the OS folder: what was walled, what was blocked, the chat's last output (kind,
//!   size, time: never the text) and, when a walled chat draws nothing, the reason. No chat text, no secrets.
use super::settings::SettingsUnit;
use infantry_core::frames::{Envelope, FrameCtx, FrameUnit, Refusal};
use infantry_protocol::frames::{WALL, WALL_GET, WALL_SET};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The owner-only setting. Session scope turns the wall on for one chat; absent or false means off.
pub const WALL_KEY: &str = "paths.wall.enabled";
/// The setting that names how long a walled chat may draw nothing before the chat says so (seconds).
pub const WALL_SILENT_KEY: &str = "limits.wall.silentSeconds";
/// What [`WALL_SILENT_KEY`] is when the owner has not set it.
pub const WALL_SILENT_DEFAULT_SECS: u64 = 60;
/// The log file's name, under [`log_dir`].
pub const WALL_LOG: &str = "wall.log";
/// The log is moved to `wall.log.1` when it passes this size, so it never grows without end.
pub const WALL_LOG_MAX_BYTES: u64 = 512 * 1024;
/// How many log lines `wall_get` hands the app.
pub const WALL_LOG_TAIL_LINES: usize = 60;
/// The folder (under the OS files root) the log lives in.
pub const WALL_LOG_UNDER_OS_ROOT: [&str; 2] = ["Logs", "wall"];

/// Is the wall on for this session? Anything but an explicit true is off.
pub fn wall_on(settings: &SettingsUnit, session: &str) -> bool {
    let v = settings.resolve(WALL_KEY, &json!({"session": session}));
    matches!(v.get("value"), Some(Value::Bool(true))) || v.get("value").and_then(Value::as_str) == Some("true")
}

/// Where the wall log is: under the OS files folder; with no OS root known, the daemon's state dir.
pub fn log_dir(os_root: Option<&str>, state_dir: &Path) -> PathBuf {
    match os_root.map(str::trim).filter(|o| !o.is_empty() && Path::new(o).is_absolute()) {
        Some(o) => WALL_LOG_UNDER_OS_ROOT.iter().fold(PathBuf::from(o), |p, s| p.join(s)),
        None => state_dir.to_path_buf(),
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn short(session: &str) -> &str {
    &session[..session.len().min(8)]
}

/// The wall log in one folder.
#[derive(Clone)]
pub struct WallLog {
    pub dir: PathBuf,
}

impl WallLog {
    pub fn new(dir: PathBuf) -> Self {
        WallLog { dir }
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(WALL_LOG)
    }

    /// One line: `<unix ms> session=<first 8 of the id> <what>`. The caller passes facts (folders, tools, codes), never chat text.
    pub fn line(&self, session: &str, what: &str) {
        use std::io::Write;
        let _ = std::fs::create_dir_all(&self.dir);
        let p = self.path();
        if std::fs::metadata(&p).map(|m| m.len() > WALL_LOG_MAX_BYTES).unwrap_or(false) {
            let _ = std::fs::rename(&p, self.dir.join(format!("{WALL_LOG}.1")));
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
            let _ = writeln!(f, "{} session={} {}", now_ms(), short(session), one_line(what));
        }
    }

    /// The last [`WALL_LOG_TAIL_LINES`] lines about `session` (all lines when `session` is empty).
    pub fn tail(&self, session: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.path()).unwrap_or_default();
        let key = format!("session={} ", short(session));
        let mut v: Vec<String> = text.lines().filter(|l| session.is_empty() || l.contains(&key)).map(str::to_string).collect();
        let n = v.len().saturating_sub(WALL_LOG_TAIL_LINES);
        v.drain(..n);
        v
    }
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

/// What a walled start did to the folders.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StartReport {
    /// Folders the wall will let the chat write.
    pub walled: Vec<PathBuf>,
    /// Folders nobody had labelled yet: this chat's start labelled them, and turning the wall off takes the label away.
    pub added: Vec<PathBuf>,
    /// How long labelling took, per folder that needed it (a big tree is slow: this is what a dark start would be).
    pub took: Vec<(PathBuf, std::time::Duration)>,
    /// Folders the wall cannot open, with the reason (they stay read only for the chat).
    pub skipped: Vec<(String, String)>,
}

/// The operating-system side of a folder label, so the bookkeeping is tested without touching real ACLs.
pub trait Labels: Send + Sync {
    fn exists(&self, dir: &Path) -> bool;
    fn has_acls(&self, dir: &Path) -> bool;
    fn is_granted(&self, dir: &Path) -> bool;
    fn grant(&self, dir: &Path) -> std::io::Result<()>;
    fn revoke(&self, dir: &Path) -> std::io::Result<()>;
}

/// The real labels (Windows mandatory integrity label; nothing elsewhere).
pub struct OsLabels;

impl Labels for OsLabels {
    fn exists(&self, dir: &Path) -> bool {
        dir.exists()
    }
    fn has_acls(&self, dir: &Path) -> bool {
        infantry_wall::volume_has_acls(dir)
    }
    fn is_granted(&self, dir: &Path) -> bool {
        infantry_wall::is_granted(dir)
    }
    fn grant(&self, dir: &Path) -> std::io::Result<()> {
        infantry_wall::ensure_grant(dir)
    }
    fn revoke(&self, dir: &Path) -> std::io::Result<()> {
        infantry_wall::revoke(dir)
    }
}

/// A labeller for tests of other modules: no folder exists, so nothing is ever labelled.
#[cfg(test)]
pub struct NothingExists;

#[cfg(test)]
impl Labels for NothingExists {
    fn exists(&self, _: &Path) -> bool {
        false
    }
    fn has_acls(&self, _: &Path) -> bool {
        true
    }
    fn is_granted(&self, _: &Path) -> bool {
        false
    }
    fn grant(&self, _: &Path) -> std::io::Result<()> {
        Ok(())
    }
    fn revoke(&self, _: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Book {
    using: HashMap<String, Vec<PathBuf>>,
    added: HashMap<String, Vec<PathBuf>>,
}

/// Which chat uses and which chat added the wall's labels. Kept in memory and in `wall-book.json` (so a daemon restart
/// does not forget what a chat added).
pub struct WallBook {
    inner: Mutex<Book>,
    file: Option<PathBuf>,
    labels: Box<dyn Labels>,
}

impl WallBook {
    pub fn new(file: Option<PathBuf>) -> Self {
        Self::with_labels(file, Box::new(OsLabels))
    }

    pub fn with_labels(file: Option<PathBuf>, labels: Box<dyn Labels>) -> Self {
        let book = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Book>(&t).ok()).unwrap_or_default();
        WallBook { inner: Mutex::new(book), file, labels }
    }

    fn save(&self, b: &Book) {
        if let Some(f) = &self.file {
            if let Some(d) = f.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::write(f, serde_json::to_string(b).unwrap_or_default());
        }
    }

    /// A walled chat starts with these folders. The labels are put on HERE, before the chat's program starts, so the time it
    /// takes and any folder that cannot be opened are known and logged (the wrapper then finds them done and skips them). The
    /// folders that carried no label are the ones this chat added.
    pub fn start(&self, session: &str, folders: &[String]) -> StartReport {
        let mut rep = StartReport::default();
        let mut b = self.inner.lock().unwrap();
        for f in folders {
            let p = PathBuf::from(f.replace('/', "\\"));
            if !self.labels.exists(&p) {
                rep.skipped.push((f.clone(), "the folder does not exist (the wall never creates it)".into()));
            } else if !self.labels.has_acls(&p) {
                rep.skipped.push((f.clone(), "its drive keeps no file permissions (FAT/exFAT), so the wall cannot protect or open it".into()));
            } else if self.labels.is_granted(&p) {
                rep.walled.push(p);
            } else {
                let t = std::time::Instant::now();
                match self.labels.grant(&p) {
                    Ok(()) => {
                        rep.took.push((p.clone(), t.elapsed()));
                        rep.added.push(p.clone());
                        rep.walled.push(p);
                    }
                    Err(e) => rep.skipped.push((f.clone(), format!("the label could not be put on it ({e}); it stays read only for this chat"))),
                }
            }
        }
        let using = b.using.entry(session.to_string()).or_default();
        for p in &rep.walled {
            if !using.contains(p) {
                using.push(p.clone());
            }
        }
        let added = b.added.entry(session.to_string()).or_default();
        for p in &rep.added {
            if !added.contains(p) {
                added.push(p.clone());
            }
        }
        self.save(&b);
        rep
    }

    /// The chat is not walled any more (turned off, restarted without the wall, or ended): the labels it added go, except
    /// a folder another walled chat still uses (that chat then owns the label). Returns each folder and what happened.
    pub fn release(&self, session: &str) -> Vec<(PathBuf, Result<String, String>)> {
        let mut b = self.inner.lock().unwrap();
        // A chat that never had the wall leaves no trace: nothing is written, nothing is touched.
        if !b.using.contains_key(session) && !b.added.contains_key(session) {
            return Vec::new();
        }
        b.using.remove(session);
        let added = b.added.remove(session).unwrap_or_default();
        let mut out = Vec::new();
        for d in added {
            if let Some(other) = b.using.iter().find(|(_, v)| v.contains(&d)).map(|(k, _)| k.clone()) {
                b.added.entry(other.clone()).or_default().push(d.clone());
                out.push((d, Ok(format!("kept: chat {} still uses it", short(&other)))));
            } else {
                out.push((d.clone(), self.labels.revoke(&d).map(|_| "label removed".to_string()).map_err(|e| e.to_string())));
            }
        }
        self.save(&b);
        out
    }

    pub fn is_walled(&self, session: &str) -> bool {
        self.inner.lock().unwrap().using.contains_key(session)
    }
}

/// The `wall_get` / `wall_set` frames: the app's and the CLI's door to the switch and the log.
pub struct WallUnit {
    pub settings: SettingsUnit,
    pub log: WallLog,
}

impl WallUnit {
    fn answer(&self, session: &str) -> Value {
        json!({"sessionId": session, "on": wall_on(&self.settings, session), "logPath": self.log.path().to_string_lossy(), "log": self.log.tail(session)})
    }
}

impl FrameUnit for WallUnit {
    fn name(&self) -> &'static str {
        "wall"
    }
    fn frames(&self) -> &'static [&'static str] {
        &[WALL_GET, WALL_SET]
    }
    fn handle(&self, env: &Envelope, ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let ty = env.r#type.as_str();
        let d: Value = serde_json::from_str(if env.data.trim().is_empty() { "{}" } else { &env.data }).map_err(|e| Refusal::new(ty, format!("bad payload ({e})")))?;
        let session = d.get("sessionId").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| Refusal::new(ty, "sessionId is required"))?.to_string();
        if ty == WALL_SET {
            let on = match d.get("on") {
                Some(Value::Bool(b)) => *b,
                Some(Value::String(s)) if s == "true" || s == "false" => s == "true",
                _ => return Err(Refusal::new(ty, "`on` must be true or false")),
            };
            // The same door every setting uses: it refuses a connection that does not hold the owner credential.
            self.settings.write(WALL_KEY, Some(&json!(on)), &json!({"scope": "session", "session": session}), ctx, "").map_err(|e| Refusal::new(ty, e))?;
            self.log.line(&session, &format!("event=switch on={on} by=owner (takes effect when the chat next starts; restart it to apply)"));
        }
        let mut e = Envelope::new(WALL, self.answer(&session).to_string());
        e.request_id = env.request_id.clone();
        Ok(vec![e])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use infantry_core::bus::EventBus;
    use infantry_core::db::Db;
    use std::sync::Arc;

    fn fresh(tag: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        std::env::temp_dir().join(format!("{tag}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)))
    }

    fn unit() -> (WallUnit, PathBuf) {
        let dir = fresh("wall-off");
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(dir.join("infantry.db")).unwrap());
        db.write(|c| c.execute_batch("CREATE TABLE IF NOT EXISTS settings (key TEXT NOT NULL PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)")).unwrap();
        (WallUnit { settings: SettingsUnit { db }, log: WallLog::new(dir.clone()) }, dir)
    }

    fn ctx(owner: bool) -> FrameCtx {
        FrameCtx { conn_id: 1, owner, bus: EventBus::new(8) }
    }

    #[test]
    fn the_wall_is_off_by_default_and_on_only_for_the_chosen_chat() {
        let (u, _) = unit();
        assert!(!wall_on(&u.settings, "chat-a"), "default: off");
        let on = Envelope::new(WALL_SET, json!({"sessionId": "chat-a", "on": true}).to_string());
        u.handle(&on, &ctx(true)).unwrap();
        assert!(wall_on(&u.settings, "chat-a"));
        assert!(!wall_on(&u.settings, "chat-b"), "another chat stays off");
        let off = Envelope::new(WALL_SET, json!({"sessionId": "chat-a", "on": false}).to_string());
        u.handle(&off, &ctx(true)).unwrap();
        assert!(!wall_on(&u.settings, "chat-a"), "and off again");
    }

    #[test]
    fn an_agent_connection_cannot_turn_the_wall_on_or_off() {
        let (u, _) = unit();
        let on = Envelope::new(WALL_SET, json!({"sessionId": "chat-a", "on": true}).to_string());
        let r = u.handle(&on, &ctx(false)).unwrap_err();
        assert!(r.0.contains("owner credential"), "{}", r.0);
        assert!(!wall_on(&u.settings, "chat-a"));
        // the generic settings door refuses it too (the key is on the owner-only list)
        assert!(super::super::settings::owner_refusal(WALL_KEY, false).is_some());
        // a read is open
        assert!(u.handle(&Envelope::new(WALL_GET, json!({"sessionId": "chat-a"}).to_string()), &ctx(false)).is_ok());
    }

    #[test]
    fn the_log_names_facts_and_is_read_back_per_chat() {
        let (u, dir) = unit();
        u.log.line("aaaaaaaa-1111", "event=walled folders=[C:\\x]");
        u.log.line("bbbbbbbb-2222", "event=walled folders=[C:\\y]");
        u.log.line("aaaaaaaa-1111", "event=blocked tool=Write path=D:\\z");
        let t = u.log.tail("aaaaaaaa-1111");
        assert_eq!(t.len(), 2, "{t:?}");
        assert!(t[1].contains("blocked") && !t.iter().any(|l| l.contains("bbbbbbbb")));
        assert_eq!(log_dir(Some("C:\\OS"), &dir), PathBuf::from("C:\\OS").join("Logs").join("wall"));
        assert_eq!(log_dir(None, &dir), dir, "no OS root: the state dir");
    }

    #[derive(Default, Clone)]
    struct FakeLabels(Arc<Mutex<std::collections::HashSet<PathBuf>>>);

    impl Labels for FakeLabels {
        fn exists(&self, d: &Path) -> bool {
            !d.to_string_lossy().contains("missing")
        }
        fn has_acls(&self, d: &Path) -> bool {
            !d.to_string_lossy().contains("exfat")
        }
        fn is_granted(&self, d: &Path) -> bool {
            self.0.lock().unwrap().contains(d)
        }
        fn grant(&self, d: &Path) -> std::io::Result<()> {
            if d.to_string_lossy().contains("refused") {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied"));
            }
            self.0.lock().unwrap().insert(d.to_path_buf());
            Ok(())
        }
        fn revoke(&self, d: &Path) -> std::io::Result<()> {
            self.0.lock().unwrap().remove(d);
            Ok(())
        }
    }

    /// WALL-OFF-1 (subtask 2): the labels a chat's wall added are exactly what turning it off removes; a label that was
    /// there before, or that another walled chat still uses, stays; a folder that cannot be opened is reported, not hidden.
    #[test]
    fn turning_the_wall_off_removes_what_it_added_and_only_that() {
        let root = fresh("wall-book");
        let labels = FakeLabels::default();
        let p = |n: &str| PathBuf::from(format!("C:\\os\\{n}"));
        labels.0.lock().unwrap().insert(p("preexisting"));
        let book = WallBook::with_labels(Some(root.join("book.json")), Box::new(labels.clone()));
        let names = ["added", "shared", "preexisting", "missing-one", "exfat-one", "refused-one"];
        let all: Vec<String> = names.iter().map(|n| p(n).to_string_lossy().into_owned()).collect();
        let rep = book.start("chat-a", &all);
        assert_eq!(rep.added, vec![p("added"), p("shared")], "only folders with no label are this chat's additions: {rep:?}");
        assert_eq!(rep.walled.len(), 3, "added, shared, preexisting");
        assert_eq!(rep.skipped.len(), 3, "missing, exfat, refused are reported: {rep:?}");
        assert!(rep.skipped.iter().any(|(f, why)| f.contains("exfat") && why.contains("no file permissions")));
        assert!(rep.skipped.iter().any(|(f, why)| f.contains("refused") && why.contains("access denied")));
        // a second walled chat uses the shared folder too (already labelled by chat-a: not its addition)
        let rep_b = book.start("chat-b", &[p("shared").to_string_lossy().into_owned()]);
        assert!(rep_b.added.is_empty());
        // chat-a's wall goes off: what only it used loses the label; the shared folder stays for chat-b; the old label stays
        let out = book.release("chat-a");
        assert_eq!(out.len(), 2);
        assert!(!labels.is_granted(&p("added")), "its own addition is removed");
        assert!(labels.is_granted(&p("shared")), "chat-b still needs it");
        assert!(labels.is_granted(&p("preexisting")), "a label that was there before stays");
        // chat-b goes off too: now the shared folder loses it
        book.release("chat-b");
        assert!(!labels.is_granted(&p("shared")));
        assert!(labels.is_granted(&p("preexisting")));
        assert!(!book.is_walled("chat-a") && !book.is_walled("chat-b"));
        // a chat that never had the wall has nothing to remove, and writes nothing
        let before = std::fs::read_to_string(root.join("book.json")).unwrap_or_default();
        assert!(book.release("never-walled").is_empty());
        assert_eq!(std::fs::read_to_string(root.join("book.json")).unwrap_or_default(), before, "an off chat does not touch the book");
    }

    /// The book survives a daemon restart: what chat-a added is still removed by a new book reading the same file.
    #[test]
    fn a_daemon_restart_does_not_forget_what_a_chat_added() {
        let root = fresh("wall-book");
        let labels = FakeLabels::default();
        let file = root.join("book.json");
        let one = PathBuf::from("C:\\os\\only");
        WallBook::with_labels(Some(file.clone()), Box::new(labels.clone())).start("chat-a", &[one.to_string_lossy().into_owned()]);
        assert!(labels.is_granted(&one));
        let after = WallBook::with_labels(Some(file), Box::new(labels.clone()));
        assert!(after.is_walled("chat-a"));
        after.release("chat-a");
        assert!(!labels.is_granted(&one));
    }
}
