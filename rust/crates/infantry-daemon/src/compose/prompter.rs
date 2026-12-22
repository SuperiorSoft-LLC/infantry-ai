// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! The sessions' [`Prompter`]: a CLI's tool approval or question becomes an owner prompt card in the mail crate's
//! [`PendingPrompts`] (`prompt_request` to every client, closed by `prompt_response` with `prompt_resolved`), and the
//! answer goes back to the CLI. The approval mode is Kotlin's `ToolApprovals` order: the `toolApproval.mode` setting
//! (session, role, project, then app scope), then `INFANTRY_TOOL_APPROVAL`, then `ask` (FIRSTRUN-PERM-1).
use std::sync::Arc;

use infantry_harness::{ApprovalMode, HarnessAnswer, HarnessQuestion};
use infantry_mail::notify::prompts::{PendingPrompts, QuestionSpec};
use infantry_protocol::prompts::PromptOption;
use serde_json::{json, Value};

use super::settings::SettingsUnit;
use crate::harness::Prompter;

pub const MODE_KEY: &str = "toolApproval.mode";
pub const MODE_ENV: [&str; 2] = ["INFANTRY_TOOL_APPROVAL", "AGENTHQ_TOOL_APPROVAL"];
pub const DEFAULT_MODE: ApprovalMode = ApprovalMode::Ask;

/// PATH-SCOPE-2 settings: the switch (default ON), the allowed folders (a list), and the card's three answers.
pub const GUARD_KEY: &str = "paths.guard.enabled";
pub const ALLOWED_KEY: &str = "paths.allowed";
/// The env the launcher sets to the OS files root (the daemon itself does not know where the OS keeps its files).
pub const OS_ROOT_ENV: &str = "INFANTRY_OS_FILES_ROOT";
/// The worktree root setting PATH-SCOPE-4 will add; an app value here is allowed as soon as it exists.
pub const WORKTREE_ROOT_KEY: &str = "paths.worktreeRoot";
/// PATH-SCOPE-5: the ONE migration switch. Off (default): only the OS root, the worktree root and the owner's lists are
/// allowed. On: every project's own folder (and so its legacy `<repo>/.worktrees`) is allowed too, for tickets that began
/// before the OS-root model. Owner only; there is no other way to allow a project outside the OS root.
pub const LEGACY_PROJECTS_KEY: &str = "paths.legacyProjectFolders";
pub const GUARD_LOG: &str = "path-guard.log";
pub const CHOICE_ONCE: &str = "Allow once";
pub const CHOICE_DENY: &str = "Deny";
pub const CHOICE_RESTART_OFF: &str = "Restart with the wall off";
pub const CHOICE_KEEP: &str = "Keep waiting";

/// A folder list setting: a JSON array of strings, or one folder per line.
pub fn folder_list(v: &Value) -> Vec<String> {
    let items: Vec<String> = match v {
        Value::Array(a) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Value::String(s) => s.lines().map(str::to_string).collect(),
        _ => Vec::new(),
    };
    items.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// The folders a session may write when `paths.allowed` is not set: its own working folder, the session's temp, the
/// harness's own config folder. (More folders, such as the OS files folder, are the owner's `paths.allowed` entries.)
pub fn default_allowed(cwd: &std::path::Path, temp: &std::path::Path, config: Option<std::path::PathBuf>) -> Vec<String> {
    let mut v = vec![cwd.to_string_lossy().into_owned(), temp.to_string_lossy().into_owned()];
    v.extend(config.map(|c| c.to_string_lossy().into_owned()));
    v
}

/// WALL-1: folders the owner opened for a session (answered yes), closed again when the session ends.
fn opened() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<std::path::PathBuf>>> {
    static OPENED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Vec<std::path::PathBuf>>>> = std::sync::OnceLock::new();
    OPENED.get_or_init(Default::default)
}

fn open_for_session(session: &str, paths: &[String], log_dir: &std::path::Path) {
    for p in paths {
        let path = std::path::Path::new(p);
        // The folder the write lands in; a folder that does not exist yet is not opened (the wall refuses to make it).
        let dir = if path.is_dir() { path } else { match path.parent() { Some(d) if d.is_dir() => d, _ => continue } };
        match infantry_wall::ensure_grant(dir) {
            Ok(()) => {
                let mut m = opened().lock().unwrap();
                let list = m.entry(session.to_string()).or_default();
                if !list.iter().any(|d| d == dir) {
                    list.push(dir.to_path_buf());
                }
            }
            Err(e) => log_guard(log_dir, &format!("session={session} wall could not open {}: {e}", dir.display())),
        }
    }
}

fn close_for_session(session: &str, log_dir: &std::path::Path) {
    let dirs = opened().lock().unwrap().remove(session).unwrap_or_default();
    for d in dirs {
        if let Err(e) = infantry_wall::revoke(&d) {
            log_guard(log_dir, &format!("session={session} wall could not close {}: {e}", d.display()));
        }
    }
}

/// A mode's wire name (`deny`, `ask`, `allowEdits`, `allowAll`; case and `_`/`-` ignored).
pub fn parse_mode(text: &str) -> Option<ApprovalMode> {
    match text.trim().to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
        "deny" => Some(ApprovalMode::Deny),
        "ask" => Some(ApprovalMode::Ask),
        "allowedits" => Some(ApprovalMode::AllowEdits),
        "allowall" => Some(ApprovalMode::AllowAll),
        _ => None,
    }
}

pub struct SessionPrompter {
    /// Where the place guard's decision log (`path-guard.log`) goes.
    pub state_dir: std::path::PathBuf,
    pub prompts: Arc<PendingPrompts>,
    pub settings: SettingsUnit,
    pub handle: tokio::runtime::Handle,
    /// The folders every session may write besides its own: the OS files root and every project's directory.
    pub roots: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    /// PATH-SCOPE-3: a session's (agent role, ticket id), for the guard card.
    pub who: Arc<dyn Fn(&str) -> (Option<String>, Option<String>) + Send + Sync>,
    /// WALL-OFF-1: the per-chat wall's bookkeeping, log and restart door.
    pub wall: WallParts,
}

/// WALL-OFF-1: what the wall needs besides the settings: which labels a chat added, the readable log, and how to restart a chat.
#[derive(Clone)]
pub struct WallParts {
    pub book: Arc<super::wall_state::WallBook>,
    pub log: super::wall_state::WallLog,
    /// Restarts a session (the owner's answer on the "restart with the wall off" card).
    pub restart: Arc<dyn Fn(&str) + Send + Sync>,
}

impl WallParts {
    #[cfg(test)]
    pub fn for_test(dir: &std::path::Path) -> Self {
        WallParts { book: Arc::new(super::wall_state::WallBook::with_labels(None, Box::new(super::wall_state::NothingExists))), log: super::wall_state::WallLog::new(dir.join("walllog")), restart: Arc::new(|_| {}) }
    }
}

/// What a guarded tool wants, for the card: `write` or `run`. (The card's wire value also allows `worktree`; core never
/// asks for one: a process start in a folder outside is refused by `spawn_check`, not asked.)
pub fn wants_of(tool: &str) -> &'static str {
    let t = tool.to_ascii_lowercase();
    if ["bash", "powershell", "shell", "cmd", "exec", "run"].iter().any(|k| t.starts_with(k)) { "run" }
    else { "write" }
}

/// The folder a file path is in (its path up to the last separator); None for a bare name.
pub fn folder_of(path: &str) -> Option<String> {
    let i = path.rfind(['/', '\\'])?;
    (i > 0).then(|| path[..i].to_string())
}

/// One line of the place guard's decision log.
fn log_guard(dir: &std::path::Path, line: &str) {
    use std::io::Write;
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(GUARD_LOG)) {
        let _ = writeln!(f, "{ms} {line}");
    }
}

impl SessionPrompter {
    fn resolve(&self, session: &str, project: Option<&str>, role: Option<&str>, env: impl Fn(&str) -> Option<String>) -> ApprovalMode {
        let d = json!({"session": session, "project": project, "role": role});
        let stored = self.settings.resolve(MODE_KEY, &d);
        if let Some(m) = stored.get("value").and_then(Value::as_str).and_then(parse_mode) {
            return m;
        }
        MODE_ENV.iter().find_map(|k| env(k).and_then(|v| parse_mode(&v))).unwrap_or(DEFAULT_MODE)
    }
}

/// A CLI question as a card.
pub fn spec_of(q: &HarnessQuestion) -> QuestionSpec {
    QuestionSpec {
        question: q.text.clone(),
        options: q.options.iter().map(|(label, description)| PromptOption { label: label.clone(), description: description.clone() }).collect(),
        multi_select: q.multi_select,
        allow_other: q.allow_other,
        timeout_ms: None,
        recommended: q.recommended.clone(),
        guard: None,
    }
}

impl Prompter for SessionPrompter {
    fn mode(&self, session: &str, project: Option<&str>, role: Option<&str>) -> ApprovalMode {
        self.resolve(session, project, role, |k| std::env::var(k).ok())
    }

    fn approve(&self, session: &str, tool: &str, input: &str, done: Box<dyn FnOnce(bool) + Send>) {
        let (p, s, t, i) = (self.prompts.clone(), session.to_string(), tool.to_string(), input.to_string());
        self.handle.spawn(async move {
            let out = p.request_approval(&s, &t, &i, None).await;
            done(out.decision.allows());
        });
    }

    fn ask(&self, session: &str, questions: Vec<HarnessQuestion>, done: Box<dyn FnOnce(Vec<HarnessAnswer>) + Send>) {
        let (p, s) = (self.prompts.clone(), session.to_string());
        self.handle.spawn(async move {
            let mut answers = Vec::with_capacity(questions.len());
            for q in &questions {
                let a = p.ask_question(&s, &spec_of(q)).await;
                let answered = a.answered;
                answers.push(HarnessAnswer { answered, answers: a.answers, other_text: a.other_text });
                if !answered {
                    break;
                }
            }
            done(answers);
        });
    }

    fn path_scope(&self, session: &str, cwd: &std::path::Path) -> Option<infantry_harness::PathScopeSpec> {
        let d = json!({"session": session});
        let on = self.settings.resolve(GUARD_KEY, &d);
        let enabled = !matches!(on.get("value"), Some(Value::Bool(false))) && on.get("value").and_then(Value::as_str) != Some("false");
        let config = std::env::var("CLAUDE_CONFIG_DIR").ok().map(std::path::PathBuf::from).or_else(|| {
            std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).ok().map(|h| std::path::Path::new(&h).join(".claude"))
        });
        // The defaults, the OS root and every project's folder (read live), the owner's own list: each adds, none replaces.
        // to this session: each adds, none replaces.
        let mut allowed = default_allowed(cwd, &std::env::temp_dir(), config);
        allowed.extend((self.roots)());
        allowed.extend(folder_list(&self.settings.resolve(ALLOWED_KEY, &d)["value"]));
        // WALL-OFF-1: the OS wall is on only for a chat the owner turned it on for. Every other chat: no wrapper, no labels.
        let wall = super::wall_state::wall_on(&self.settings, session);
        if wall {
            let rep = self.wall.book.start(session, &allowed);
            let list = |v: &[std::path::PathBuf]| v.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("; ");
            let took = rep.took.iter().map(|(d, t)| format!("{} {} ms", d.display(), t.as_millis())).collect::<Vec<_>>().join("; ");
            self.wall.log.line(session, &format!("event=walled folders=[{}] newly-labelled=[{}] labelling-took=[{took}]", list(&rep.walled), list(&rep.added)));
            for (f, why) in &rep.skipped {
                self.wall.log.line(session, &format!("event=not-walled folder={f} reason={why}"));
            }
        } else {
            // Not walled (any more): take away what this chat's wall added earlier, so an off chat leaves nothing behind.
            for (dir, res) in self.wall.book.release(session) {
                self.wall.log.line(session, &format!("event=unwalled folder={} result={}", dir.display(), res.unwrap_or_else(|e| format!("could not remove the label: {e}"))));
            }
        }
        Some(infantry_harness::PathScopeSpec { enabled, allowed, wall })
    }

    fn path_approval(&self, session: &str, tool: &str, paths: &[String], done: Box<dyn FnOnce(infantry_harness::PathChoice) + Send>) {
        use infantry_harness::PathChoice;
        let (p, s, t, ps) = (self.prompts.clone(), session.to_string(), tool.to_string(), paths.to_vec());
        let dir = self.state_dir.clone();
        let (agent, ticket) = (self.who)(session);
        let off = self.settings.resolve(GUARD_KEY, &json!({"session": session}));
        let guard_off = matches!(off.get("value"), Some(Value::Bool(false))) || off.get("value").and_then(Value::as_str) == Some("false");
        let (walled, wall_log) = (super::wall_state::wall_on(&self.settings, session), self.wall.log.clone());
        self.handle.spawn(async move {
            let opt = |l: &str, d: &str| PromptOption { label: l.into(), description: d.into() };
            let spec = QuestionSpec {
                question: format!("{t} wants to write outside the allowed folders: {}", ps.join(", ")),
                options: vec![
                    opt(CHOICE_ONCE, "Let this one write through."),
                    opt(CHOICE_DENY, "Refuse; the agent is told so in plain words."),
                ],
                multi_select: false,
                allow_other: false,
                timeout_ms: None,
                recommended: Some(CHOICE_DENY.into()),
                guard: Some(infantry_protocol::prompts::PathGuardInfo { agent, ticket, paths: ps.clone(), wants: wants_of(&t).into(), guard_off }),
            };
            let a = p.ask_question(&s, &spec).await;
            let (choice, word) = match (a.answered, a.answers.first().map(String::as_str)) {
                (true, Some(CHOICE_ONCE)) => (PathChoice::AllowOnce, "allow-once"),
                (true, _) => (PathChoice::Deny, "deny"),
                (false, _) => (PathChoice::Deny, "deny-unanswered"),
            };
            log_guard(&dir, &format!("session={s} tool={t} paths={} decision={word}", ps.join(";")));
            if walled {
                // WALL-OFF-1: what the walled chat tried and what was answered (tool and folders: never the content written).
                wall_log.line(&s, &format!("event={} tool={t} paths={}", if matches!(choice, PathChoice::AllowOnce) { "opened-by-owner" } else { "blocked" }, ps.join(";")));
            }
            // WALL-1: the OS wall refuses what the owner has not opened. A yes opens the folder for the rest of the session.
            // Only a walled chat has a wall to open: another chat's yes labels nothing.
            if walled && matches!(choice, PathChoice::AllowOnce) {
                open_for_session(&s, &ps, &dir);
            }
            done(choice);
        });
    }

    fn spawn_check(&self, cwd: &std::path::Path) -> Result<(), String> {
        use infantry_harness::path_scope::{PathScope, Verdict};
        let d = json!({});
        let on = self.settings.resolve(GUARD_KEY, &d);
        if matches!(on.get("value"), Some(Value::Bool(false))) || on.get("value").and_then(Value::as_str) == Some("false") {
            return Ok(());
        }
        // No default for the folder itself: only the OS root, the worktree root, every project, and what the owner allowed.
        let mut allowed = (self.roots)();
        // The daemon's own state folder (the Assistant's folder, session files) is the daemon's, not an agent's choice.
        allowed.push(self.state_dir.to_string_lossy().into_owned());
        allowed.extend(folder_list(&self.settings.resolve(ALLOWED_KEY, &d)["value"]));
        match PathScope::new(true, &allowed).check(&cwd.to_string_lossy(), "/") {
            Verdict::Allow => Ok(()),
            Verdict::Outside(p) => {
                log_guard(&self.state_dir, &format!("spawn refused cwd={p}"));
                let why = if crate::build_root::os_files_root().is_none() { format!(" ({OS_ROOT_ENV} is not set: the launcher has not told the daemon where the OS files folder is, so nothing is guessed)") } else { String::new() };
                Err(format!("the working folder {p} is outside the allowed folders{why}; the owner can add it to the paths.allowed setting"))
            }
        }
    }

    fn wall_note(&self, session: &str, line: &str) {
        self.wall.log.line(session, line);
    }

    fn wall_silent_after(&self) -> std::time::Duration {
        let v = self.settings.resolve(super::wall_state::WALL_SILENT_KEY, &json!({}));
        let secs = v.get("value").and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok()))).filter(|n| *n > 0).unwrap_or(super::wall_state::WALL_SILENT_DEFAULT_SECS);
        std::time::Duration::from_secs(secs)
    }

    fn wall_silent(&self, session: &str, reason: &str) {
        let (p, s, log, restart, settings) = (self.prompts.clone(), session.to_string(), self.wall.log.clone(), self.wall.restart.clone(), SettingsUnit { db: self.settings.db.clone() });
        log.line(session, &format!("event=silent reason={reason}"));
        let (path, reason) = (log.path().display().to_string(), reason.to_string());
        self.handle.spawn(async move {
            let opt = |l: &str, d: &str| PromptOption { label: l.into(), description: d.into() };
            let spec = QuestionSpec {
                question: format!("This chat has the wall on and has shown nothing yet. {reason} The wall log is at {path}. Restart it with the wall off?"),
                options: vec![
                    opt(CHOICE_RESTART_OFF, "Turn the wall off for this chat and start it again."),
                    opt(CHOICE_KEEP, "Keep the wall on and keep waiting."),
                ],
                multi_select: false,
                allow_other: false,
                timeout_ms: None,
                recommended: Some(CHOICE_RESTART_OFF.into()),
                guard: None,
            };
            let a = p.ask_question(&s, &spec).await;
            if a.answered && a.answers.first().map(String::as_str) == Some(CHOICE_RESTART_OFF) {
                // The owner answered this card (a card answers only to the owner's own client): the switch goes off for this chat.
                let _ = settings.set_scoped(super::wall_state::WALL_KEY, json!(false), "session", &s);
                log.line(&s, "event=switch on=false by=owner (answered the silent-chat card); restarting the chat");
                restart(&s);
            }
        });
    }

    fn end(&self, session: &str) {
        for (dir, res) in self.wall.book.release(session) {
            self.wall.log.line(session, &format!("event=ended folder={} result={}", dir.display(), res.unwrap_or_else(|e| format!("could not remove the label: {e}"))));
        }
        close_for_session(session, &self.state_dir);
        self.prompts.end_session(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::settings::SETTINGS_SET;
    use infantry_core::bus::EventBus;
    use infantry_core::db::Db;
    use infantry_core::frames::{Envelope, FrameCtx, FrameUnit};
    use infantry_mail::notify::prompts::{Decision, TimeoutPolicy};
    use infantry_protocol::prompts::{PromptRequest, PromptResponse};
    use std::sync::Mutex;
    use std::time::Duration;

    type Frames = Arc<Mutex<Vec<(String, String)>>>;

    /// A prompter over a throwaway settings db and a prompt store with no timer; the frames the store emits are collected.
    fn prompter() -> (SessionPrompter, Frames, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("infantry-prompter-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(dir.join("infantry.db")).unwrap());
        db.write(|c| c.execute_batch("CREATE TABLE IF NOT EXISTS settings (key TEXT NOT NULL PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)")).unwrap();
        let prompts = Arc::new(PendingPrompts::new(None, Arc::new(|_| None), Arc::new(|_| TimeoutPolicy { timeout_ms: 0, on_timeout: Decision::Deny }), Arc::new(|| 0)));
        let frames: Frames = Arc::default();
        let sink = frames.clone();
        prompts.set_sink(move |ty, data, _session| sink.lock().unwrap().push((ty.to_string(), data)));
        (SessionPrompter { state_dir: dir.clone(), roots: Arc::new(Vec::new), who: Arc::new(|_| (None, None)), prompts, settings: SettingsUnit { db }, handle: tokio::runtime::Handle::current(), wall: WallParts::for_test(&dir) }, frames, dir)
    }

    /// A `settings_set` through the unit's own frame, as a client sends it.
    fn set(p: &SessionPrompter, body: Value) {
        let ctx = FrameCtx { conn_id: 1, owner: true, bus: EventBus::new(8) };
        p.settings.handle(&Envelope::new(SETTINGS_SET, body.to_string()), &ctx).unwrap();
    }

    fn mode(p: &SessionPrompter, session: &str, project: Option<&str>, env: Option<&str>) -> ApprovalMode {
        p.resolve(session, project, None, |k| env.filter(|_| k == MODE_ENV[0]).map(String::from))
    }

    async fn frame(frames: &Frames, ty: &str) -> String {
        for _ in 0..300 {
            if let Some((_, data)) = frames.lock().unwrap().iter().find(|(t, _)| t == ty) {
                return data.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no {ty} frame was emitted");
    }

    /// APPROVAL-ASK-1: QA set `toolApproval.mode=ask` on a scratch daemon; the value is the one a session launches with.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_asks_unless_a_setting_or_the_environment_says_otherwise() {
        let (p, _, dir) = prompter();
        assert_eq!(mode(&p, "s1", Some("proj"), None), ApprovalMode::Ask, "nothing set: the fresh-install default asks");
        assert_eq!(mode(&p, "s1", Some("proj"), Some("allowAll")), ApprovalMode::AllowAll, "the environment comes after the settings, before the default");
        set(&p, json!({"key": MODE_KEY, "value": "ask"}));
        assert_eq!(mode(&p, "s1", Some("proj"), Some("allowAll")), ApprovalMode::Ask, "the stored app value beats the environment");
        set(&p, json!({"key": MODE_KEY, "value": "allowEdits", "scope": "project", "project": "proj"}));
        assert_eq!(mode(&p, "s1", Some("proj"), None), ApprovalMode::AllowEdits, "the project beats the app");
        assert_eq!(mode(&p, "s1", Some("other"), None), ApprovalMode::Ask, "another project keeps the app value");
        set(&p, json!({"key": MODE_KEY, "value": "deny", "scope": "session", "session": "s1"}));
        assert_eq!(mode(&p, "s1", Some("proj"), None), ApprovalMode::Deny, "the session beats the project");
        assert_eq!(mode(&p, "s2", Some("proj"), None), ApprovalMode::AllowEdits, "a sibling session keeps the project's");
        set(&p, json!({"key": MODE_KEY, "value": "yolo"}));
        assert_eq!(mode(&p, "s3", None, None), ApprovalMode::Ask, "an unknown stored value is no setting: the default applies");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// APPROVAL-ASK-1: in ask mode a tool call that reaches the harness's approval raises ONE owner card, the CLI is held
    /// (nothing answers it), the open card is what `session.blockedMinutes` reads, and the owner's answer releases it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_approval_raises_a_card_and_holds_the_cli_until_the_owner_answers() {
        for (decision, allowed) in [("allow_once", true), ("deny", false)] {
            let (p, frames, dir) = prompter();
            let (tx, rx) = std::sync::mpsc::channel();
            p.approve("s1", "Bash", r#"{"command":"mkdir x"}"#, Box::new(move |allow| tx.send(allow).unwrap()));
            let card: PromptRequest = serde_json::from_str(&frame(&frames, "prompt_request").await).unwrap();
            assert_eq!((card.kind.as_str(), card.tool.as_deref(), card.session_id.as_str()), ("tool_approval", Some("Bash"), "s1"), "{decision}");
            assert!(card.input.as_deref().is_some_and(|i| i.contains("mkdir x")), "the card shows what would run: {card:?}");
            assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "{decision}: the CLI is held while the card is open");
            let open = p.prompts.snapshot();
            assert_eq!(open.iter().map(|c| c.session_id.as_str()).collect::<Vec<_>>(), vec!["s1"], "{decision}: the open card is the blocked-minutes input");
            let reply: PromptResponse = serde_json::from_value(json!({"promptId": card.prompt_id, "decision": decision})).unwrap();
            p.prompts.respond(&reply, "owner").unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), allowed, "{decision}");
            assert!(p.prompts.snapshot().is_empty(), "{decision}: an answered card closes");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn modes_parse_from_their_wire_names() {
        assert_eq!(parse_mode("allowAll"), Some(ApprovalMode::AllowAll));
        assert_eq!(parse_mode("allow_edits"), Some(ApprovalMode::AllowEdits));
        assert_eq!(parse_mode(" ASK "), Some(ApprovalMode::Ask));
        assert_eq!(parse_mode("deny"), Some(ApprovalMode::Deny));
        assert_eq!(parse_mode("yolo"), None);
    }

    fn rig(tag: &str, timeout_ms: i64) -> (SessionPrompter, std::path::PathBuf, Arc<std::sync::Mutex<Vec<String>>>, tokio::runtime::Runtime) {
        let dir = std::env::temp_dir().join(format!("ps2-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(infantry_core::db::Db::open(dir.join("infantry.db")).unwrap());
        db.write(|c| c.execute_batch("CREATE TABLE IF NOT EXISTS settings (key TEXT NOT NULL PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)")).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let prompts = Arc::new(PendingPrompts::new(
            None,
            Arc::new(|_: &str| None),
            Arc::new(move |_: &str| infantry_mail::notify::prompts::TimeoutPolicy { timeout_ms, ..Default::default() }),
            Arc::new(|| 1),
        ));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = seen.clone();
        prompts.set_sink(move |ty, data, _| {
            if ty == "prompt_request" {
                s.lock().unwrap().push(data);
            }
        });
        (SessionPrompter { state_dir: dir.clone(), prompts, settings: SettingsUnit { db }, handle: rt.handle().clone(), roots: Arc::new(Vec::new), who: Arc::new(|_| (None, None)), wall: WallParts::for_test(&dir) }, dir, seen, rt)
    }

    /// Asks the guard and answers like a client would (None = nobody answers).
    fn ask(p: &SessionPrompter, seen: &Arc<std::sync::Mutex<Vec<String>>>, answer: Option<&str>) -> infantry_harness::PathChoice {
        let (tx, rx) = std::sync::mpsc::channel();
        p.path_approval("s1", "Write", &["D:\\x\\a.txt".to_string()], Box::new(move |c| tx.send(c).unwrap()));
        if let Some(a) = answer {
            let id = loop {
                if let Some(d) = seen.lock().unwrap().pop() {
                    let v: Value = serde_json::from_str(&d).unwrap();
                    assert!(v["question"].as_str().unwrap().contains("D:\\x\\a.txt"), "the card names the path");
                    assert_eq!(v["options"].as_array().unwrap().len(), 2, "Allow once / Deny only");
                    break v["promptId"].as_str().unwrap().to_string();
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            let r = infantry_protocol::prompts::PromptResponse { prompt_id: id, decision: None, answers: vec![a.to_string()], other_text: None };
            p.prompts.respond(&r, "owner").unwrap();
        }
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap()
    }

    #[test]
    fn a_write_outside_raises_a_card_and_each_answer_comes_back_and_is_logged() {
        use infantry_harness::PathChoice as C;
        let (p, dir, seen, _rt) = rig("ans", 60_000);
        assert_eq!(ask(&p, &seen, Some(CHOICE_ONCE)), C::AllowOnce);
        assert_eq!(ask(&p, &seen, Some(CHOICE_DENY)), C::Deny);
        let log = std::fs::read_to_string(dir.join(GUARD_LOG)).unwrap();
        for w in ["decision=allow-once", "decision=deny"] {
            assert!(log.contains(w), "{w} in {log}");
        }
        assert!(log.contains("tool=Write") && log.contains("a.txt"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn nobody_answering_is_a_deny_after_the_timeout_and_is_logged() {
        let (p, dir, seen, _rt) = rig("to", 150);
        assert_eq!(ask(&p, &seen, None), infantry_harness::PathChoice::Deny);
        assert!(std::fs::read_to_string(dir.join(GUARD_LOG)).unwrap().contains("decision=deny"), "the card's recommended answer is Deny, so a timeout denies");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_wall_is_off_by_default_on_for_the_chosen_chat_only_and_logged() {
        use super::super::wall_state::WALL_KEY;
        let (p, dir, _seen, _rt) = rig("wall", 1000);
        let cwd = std::path::Path::new("C:/Work Files/p");
        assert!(!p.path_scope("s1", cwd).unwrap().wall, "default: no wall, no wrapper, no labels");
        let ctx = FrameCtx { conn_id: 1, owner: true, bus: EventBus::new(8) };
        p.settings.handle(&Envelope::new(SETTINGS_SET, json!({"key": WALL_KEY, "value": true, "scope": "session", "session": "s1"}).to_string()), &ctx).unwrap();
        let on = p.path_scope("s1", cwd).unwrap();
        assert!(on.wall && on.enabled, "the chosen chat is walled");
        assert!(!p.path_scope("s2", cwd).unwrap().wall, "every other chat is exactly as before");
        let log = p.wall.log.tail("s1").join("\n");
        assert!(log.contains("event=walled") && log.contains("folders=["), "{log}");
        assert!(p.wall.log.tail("s2").is_empty(), "an off chat writes nothing to the wall log");
        p.settings.handle(&Envelope::new(SETTINGS_SET, json!({"key": WALL_KEY, "value": false, "scope": "session", "session": "s1"}).to_string()), &ctx).unwrap();
        assert!(!p.path_scope("s1", cwd).unwrap().wall, "and off again");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_guard_is_on_by_default_with_the_working_folder_allowed_and_the_settings_change_it() {
        let (p, dir, _seen, _rt) = rig("set", 1000);
        let cwd = std::path::Path::new("C:/Work Files/p");
        let spec = p.path_scope("s1", cwd).unwrap();
        assert!(spec.enabled, "default ON");
        assert!(spec.allowed.iter().any(|a| a.contains("Work Files")));
        p.settings.set_for_test(ALLOWED_KEY, json!(["E:/owner-files", "F:/more"]));
        let allowed = p.path_scope("s1", cwd).unwrap().allowed;
        assert!(allowed.contains(&"E:/owner-files".to_string()) && allowed.contains(&"F:/more".to_string()));
        assert!(allowed.iter().any(|a| a.contains("Work Files")), "paths.allowed adds to the defaults");
        p.settings.set_for_test(GUARD_KEY, json!(false));
        assert!(!p.path_scope("s1", cwd).unwrap().enabled);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_default_allowed_list_holds_the_os_root_and_every_live_project_and_paths_allowed_adds_to_it() {
        use infantry_harness::path_scope::{PathScope, Verdict};
        let live: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(vec!["E:/OS Files".into(), "F:/proj-a".into()]));
        let (mut p, dir, _seen, _rt) = rig("roots", 1000);
        let l = live.clone();
        p.roots = Arc::new(move || l.lock().unwrap().clone());
        let cwd = std::path::Path::new("F:/proj-a/.worktrees/t1");
        let judge = |p: &SessionPrompter, path: &str| {
            let spec = p.path_scope("s1", cwd).unwrap();
            PathScope::new(spec.enabled, &spec.allowed).check(path, "F:/proj-a/.worktrees/t1")
        };
        assert_eq!(judge(&p, "E:/OS Files/Dev/work/x.rs"), Verdict::Allow, "OS files root");
        assert_eq!(judge(&p, "F:/proj-a/src/a.rs"), Verdict::Allow, "a project folder");
        assert!(matches!(judge(&p, "D:\\stuff\\a.txt"), Verdict::Outside(_)), "D:\\ is held");
        assert!(matches!(judge(&p, "C:\\Users\\me\\notes.txt"), Verdict::Outside(_)), "the user home is held");
        assert!(matches!(judge(&p, "G:/proj-b/a.rs"), Verdict::Outside(_)), "a project not created yet");
        live.lock().unwrap().push("G:/proj-b".into());
        assert_eq!(judge(&p, "G:/proj-b/a.rs"), Verdict::Allow, "a new project works at once");
        p.settings.set_for_test(ALLOWED_KEY, json!(["H:/extra"]));
        assert_eq!(judge(&p, "H:/extra/a"), Verdict::Allow, "paths.allowed adds");
        assert_eq!(judge(&p, "F:/proj-a/src/a.rs"), Verdict::Allow, "and does not replace the defaults");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_process_starts_only_in_an_allowed_folder_unless_the_guard_is_off_or_the_owner_allowed_it() {
        let (mut p, dir, _seen, _rt) = rig("spawn", 1000);
        p.roots = Arc::new(|| vec!["E:/OS Files".into(), "F:/proj-a".into()]);
        let at = |p: &SessionPrompter, f: &str| p.spawn_check(std::path::Path::new(f));
        assert!(at(&p, "E:/OS Files/Dev/work/worktrees/repo/t1").is_ok(), "the OS root");
        assert!(at(&p, "F:/proj-a/src").is_ok(), "a project folder");
        let e = at(&p, "D:/stuff").unwrap_err();
        assert!(e.contains("D:/stuff") && e.contains("paths.allowed"), "{e}");
        assert!(at(&p, "C:/Users/me").is_err(), "the user home is refused");
        p.settings.set_for_test(ALLOWED_KEY, json!(["D:/stuff"]));
        assert!(at(&p, "D:/stuff/sub").is_ok(), "the owner allowed it");
        p.settings.set_for_test(ALLOWED_KEY, json!([]));
        assert!(at(&p, "D:/stuff").is_err());
        p.settings.set_for_test(GUARD_KEY, json!(false));
        assert!(at(&p, "D:/stuff").is_ok(), "guard off: everything starts");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// PATH-SCOPE-5: a project folder outside the OS root is refused, with the OS root as the only automatic allowance;
    /// the owner's migration switch allows it.
    #[test]
    fn a_project_outside_the_os_root_is_refused_until_the_owner_migrates() {
        let (mut p, dir, _seen, _rt) = rig("outside-root", 1000);
        let projects = vec!["F:/proj-a".to_string()];
        let wt = std::path::PathBuf::from("E:/OS Files/Dev/work/worktrees");
        let at = |p: &SessionPrompter, f: &str| p.spawn_check(std::path::Path::new(f));
        p.roots = Arc::new({ let (projects, wt) = (projects.clone(), wt.clone()); move || crate::compose::worktree_root::guard_roots(Some("E:/OS Files"), Some(&wt), &projects, false) });
        assert!(at(&p, "E:/OS Files/Dev/proj-b/src").is_ok(), "a project inside the OS root");
        assert!(at(&p, "E:/OS Files/Dev/work/worktrees/repo/t1").is_ok(), "the worktree root");
        let e = at(&p, "F:/proj-a/.worktrees/t1").unwrap_err();
        assert!(e.contains("F:/proj-a") && e.contains("outside the allowed folders"), "{e}");
        p.roots = Arc::new(move || crate::compose::worktree_root::guard_roots(Some("E:/OS Files"), Some(&wt), &projects, true));
        assert!(at(&p, "F:/proj-a/.worktrees/t1").is_ok(), "the owner's migration switch keeps legacy worktrees working");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// PATH-SCOPE-6: there is no "allow this folder" answer: the card offers Allow once and Deny, and an answer that is
    /// neither (an old client sending the retired label) is a Deny.
    #[test]
    fn the_card_offers_allow_once_and_deny_only_and_a_retired_answer_denies() {
        let (p, dir, seen, _rt) = rig("two", 60_000);
        let (tx, rx) = std::sync::mpsc::channel();
        p.path_approval("s1", "Write", &["D:\\x\\a.txt".to_string()], Box::new(move |c| tx.send(c).unwrap()));
        let id = loop {
            if let Some(d) = seen.lock().unwrap().pop() { break serde_json::from_str::<Value>(&d).unwrap()["promptId"].as_str().unwrap().to_string(); }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let old = infantry_protocol::prompts::PromptResponse { prompt_id: id.clone(), decision: None, answers: vec!["Allow this folder for this ticket".into()], other_text: None };
        assert!(p.prompts.respond(&old, "owner").is_err(), "the retired label is no option");
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "and nothing is allowed by it");
        let deny = infantry_protocol::prompts::PromptResponse { prompt_id: id, decision: None, answers: vec![CHOICE_DENY.into()], other_text: None };
        p.prompts.respond(&deny, "owner").unwrap();
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), infantry_harness::PathChoice::Deny);
        let cwd = std::path::Path::new("C:/Work Files/p");
        assert!(!p.path_scope("s1", cwd).unwrap().allowed.iter().any(|a| a == "D:\\x"), "nothing is remembered");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// PATH-SCOPE-6: every non-owner identity is refused on a guard card, the card stays open and the write stays held;
    /// a stored `paths.granted` value no longer widens anything.
    #[test]
    fn every_non_owner_identity_is_refused_and_the_write_stays_held() {
        let (p, dir, seen, _rt) = rig("routes", 60_000);
        p.settings.set_for_test("paths.granted", json!(["D:\\x"]));
        assert!(!p.path_scope("s1", std::path::Path::new("C:/Work Files/p")).unwrap().allowed.iter().any(|a| a == "D:\\x"), "paths.granted is retired");
        let (tx, rx) = std::sync::mpsc::channel();
        p.path_approval("s1", "Write", &["D:\\x\\a.txt".to_string()], Box::new(move |c| tx.send(c).unwrap()));
        let id = loop {
            if let Some(d) = seen.lock().unwrap().pop() { break serde_json::from_str::<Value>(&d).unwrap()["promptId"].as_str().unwrap().to_string(); }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let r = infantry_protocol::prompts::PromptResponse { prompt_id: id.clone(), decision: None, answers: vec![CHOICE_ONCE.into()], other_text: None };
        // The identities each route stamps: a raw ws frame / the CLI (a non-owner connection), the MCP tool (pm), a script
        // run, a hook, a plugin, session_act.
        for who in ["client:9", "pm:abcd1234", "script:test-daemon", "hook:on_mail", "plugin:Infantry_Notes", "tool:infantry_session_act"] {
            assert!(p.prompts.respond(&r, who).unwrap_err().contains("only the owner"), "{who}");
        }
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "the write is still held");
        p.prompts.respond(&r, "owner").unwrap();
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), infantry_harness::PathChoice::AllowOnce);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// PATH-SCOPE-6, the raw websocket frame and the CLI (`infantry prompt answer` sends the same `prompt_response`): an
    /// agent's connection (not the owner's) is refused through the real frame unit; the owner's connection resolves it.
    #[test]
    fn a_prompt_response_frame_from_an_agent_connection_is_refused_and_the_owner_one_resolves() {
        let (p, dir, seen, _rt) = rig("ws", 60_000);
        let unit = infantry_mail::notify::units::PromptsUnit::new(p.prompts.clone(), None);
        let (tx, rx) = std::sync::mpsc::channel();
        p.path_approval("s1", "Write", &["D:\\x\\a.txt".to_string()], Box::new(move |c| tx.send(c).unwrap()));
        let id = loop {
            if let Some(d) = seen.lock().unwrap().pop() { break serde_json::from_str::<Value>(&d).unwrap()["promptId"].as_str().unwrap().to_string(); }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let frame = Envelope::new("prompt_response", json!({"promptId": id, "answers": [CHOICE_ONCE]}).to_string());
        let agent = FrameCtx { conn_id: 4, owner: false, bus: EventBus::new(8) };
        let refused = unit.handle(&frame, &agent).err().expect("an agent connection must be refused");
        assert!(format!("{refused:?}").contains("only the owner"), "{refused:?}");
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "still held");
        let owner = FrameCtx { conn_id: 1, owner: true, bus: EventBus::new(8) };
        unit.handle(&frame, &owner).ok().expect("the owner's connection answers");
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), infantry_harness::PathChoice::AllowOnce);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// PATH-SCOPE-6: a refused, closed, timed-out or ended card is a Deny (nothing is ever an allow by default).
    #[test]
    fn closed_ended_and_unreachable_cards_deny() {
        // Timeout (no answer).
        let (p, dir, seen, _rt) = rig("t6", 150);
        assert_eq!(ask(&p, &seen, None), infantry_harness::PathChoice::Deny, "timeout");
        let _ = std::fs::remove_dir_all(dir);
        // The session ends while the card is open (closed / locked / no owner device: nobody answers, the session goes).
        let (p, dir, seen, _rt) = rig("t7", 60_000);
        let (tx, rx) = std::sync::mpsc::channel();
        p.path_approval("s1", "Write", &["D:\\x\\a.txt".to_string()], Box::new(move |c| tx.send(c).unwrap()));
        while seen.lock().unwrap().is_empty() { std::thread::sleep(std::time::Duration::from_millis(5)); }
        p.end("s1");
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), infantry_harness::PathChoice::Deny, "session ended");
        seen.lock().unwrap().clear();
        // The daemon closes every card (shutdown / the owner's window closed for good).
        let (tx, rx) = std::sync::mpsc::channel();
        p.path_approval("s2", "Write", &["D:\\x\\b.txt".to_string()], Box::new(move |c| tx.send(c).unwrap()));
        while seen.lock().unwrap().is_empty() { std::thread::sleep(std::time::Duration::from_millis(5)); }
        p.prompts.close_all("shutdown");
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), infantry_harness::PathChoice::Deny, "closed");
        // A refused answer (wrong identity) leaves the card open and the write held, never allowed.
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_cli_question_keeps_its_labels_and_recommendation() {
        let q = HarnessQuestion { text: "Which?".into(), options: vec![("A".into(), "first".into()), ("B".into(), String::new())], multi_select: true, allow_other: true, recommended: Some("A".into()) };
        let s = spec_of(&q);
        assert_eq!(s.options.len(), 2);
        assert_eq!(s.options[0].description, "first");
        assert!(s.multi_select && s.allow_other);
        assert_eq!(s.recommended.as_deref(), Some("A"));
    }

    // ---- PATH-SCOPE-3: the guard card carries what the OS window draws ----

    #[test]
    fn what_a_tool_wants_is_write_or_run() {
        for t in ["Write", "Edit", "MultiEdit", "NotebookEdit"] { assert_eq!(wants_of(t), "write", "{t}"); }
        for t in ["Bash", "PowerShell", "shell"] { assert_eq!(wants_of(t), "run", "{t}"); }
    }

    #[test]
    fn the_guard_card_names_agent_ticket_path_what_it_wants_and_a_switch_that_is_off() {
        let (mut p, dir, seen, _rt) = rig("info", 60_000);
        p.who = Arc::new(|_| (Some("fullstack".into()), Some("ticket-2d6d7cdb".into())));
        let (tx, rx) = std::sync::mpsc::channel();
        p.path_approval("s1", "Write", &["D:\\x\\a.txt".to_string()], Box::new(move |c| tx.send(c).unwrap()));
        let card: Value = loop {
            if let Some(d) = seen.lock().unwrap().pop() { break serde_json::from_str(&d).unwrap(); }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let g = &card["guard"];
        assert_eq!(g["agent"], "fullstack");
        assert_eq!(g["ticket"], "ticket-2d6d7cdb");
        assert_eq!(g["wants"], "write");
        assert_eq!(g["paths"][0], "D:\\x\\a.txt");
        assert_eq!(g["guardOff"], false);
        p.settings.set_for_test(GUARD_KEY, json!(false));
        let (tx2, _rx2) = std::sync::mpsc::channel();
        p.path_approval("s1", "Bash", &["D:\\y".to_string()], Box::new(move |c| tx2.send(c).unwrap()));
        let card: Value = loop {
            if let Some(d) = seen.lock().unwrap().pop() { break serde_json::from_str(&d).unwrap(); }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(card["guard"]["guardOff"], true, "a plain note when the guard switch is off");
        assert_eq!(card["guard"]["wants"], "run");
        drop(rx);
        let _ = std::fs::remove_dir_all(dir);
    }
}
