// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! The host-side scope of a frame a plugin asks for a caller (Kotlin `LocalSpawns` + `KillScope` + `ProjectScope`):
//! a plugin working for an agent session may do no more than that session could itself.
//!
//! - **Spawn depth**: a `new` (or `ticket_start`) for a session at depth `d` makes a child at `d + 1`; above the setting
//!   `limits.concurrency.maxDepth` (default [`MAX_DEPTH`]) it is refused. Depth is the session's place in the
//!   recorded `spawnerSessionId` chain.
//! - **Kill scope**: `kill` / `session_delete`. No session may kill itself; a session may kill the sessions it spawned;
//!   a privileged role ([`PRIVILEGED_ROLES`]) any session in its own project; no one else.
//! - **Project scope**: a frame naming a `projectId` other than the caller's is refused unless the caller's role
//!   crosses projects ([`CROSS_PROJECT_ROLES`]).
//!
//! The owner (no session) and a plugin's own work (no caller) are not scoped.
use infantry_plugin_host::CallContext;
use infantry_protocol::session::SessionRecord;
use serde_json::Value;

/// `limits.concurrency.maxDepth` (LimitRegistry): how deep a session spawned through a tool may sit.
pub const MAX_DEPTH_KEY: &str = "limits.concurrency.maxDepth";
pub const MAX_DEPTH: i64 = 1;
/// Roles that may kill any session of their own project (`ProjectScope.PRIVILEGED_ROLES`).
pub const PRIVILEGED_ROLES: [&str; 3] = ["pm", "owner", "assistant"];
/// Roles that may reach another project (`ProjectScope.CROSS_PROJECT_ROLES`).
pub const CROSS_PROJECT_ROLES: [&str; 2] = ["owner", "assistant"];
/// Frames that create a session.
const SPAWNS: [&str; 2] = [crate::wire::NEW, "ticket_start"];
/// Frames that end a session.
const KILLS: [&str; 2] = [crate::wire::KILL, crate::wire::SESSION_DELETE];

fn blank(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// The calling session, None for the owner or no caller.
fn caller_session(ctx: Option<&CallContext>) -> Option<&str> {
    let ctx = ctx?;
    blank(&ctx.client_session_id).or_else(|| blank(&ctx.caller.active_session))
}

/// The session's depth in the spawner chain (a root session is 0; a broken or cyclic chain stops where it breaks).
pub fn depth_of(id: &str, records: &[SessionRecord]) -> i64 {
    let mut depth = 0;
    let mut at = id.to_string();
    let mut seen = std::collections::HashSet::new();
    while seen.insert(at.clone()) {
        let Some(parent) = records.iter().find(|r| r.id == at).and_then(|r| blank(&r.spawner_session_id).map(str::to_string)) else { break };
        depth += 1;
        at = parent;
    }
    depth
}

/// The session a `kill` / `session_delete` names: the frame's session id, else the first word of its data.
fn kill_target(frame_session: Option<&str>, data: &str) -> Option<String> {
    frame_session.map(str::to_string).or_else(|| data.split_whitespace().next().map(str::to_string)).filter(|s| !s.is_empty())
}

/// SEC-PLUGIN-1 / SVC-SECRET: `plugin_secret_get`, `_set` and `_clear` from a plugin reach the secret of THAT plugin and no other. The module comes from the
/// host (the manifest's module id), never from the request: a request that names another module is refused, one that
/// names none is filled in. Returns the request data to dispatch.
pub fn own_secret_request(frame: &str, module: &str, data: &str) -> Result<String, String> {
    let mut v: Value = if data.trim().is_empty() { Value::Object(Default::default()) } else { serde_json::from_str(data).map_err(|e| format!("{frame} refused: malformed request ({e})"))? };
    let Some(o) = v.as_object_mut() else { return Err(format!("{frame} refused: malformed request")) };
    if let Some(named) = o.get("module").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty()) {
        if !named.eq_ignore_ascii_case(module) {
            return Err(format!("{frame} refused: a plugin reaches only its own secrets ({module}), not those of {named}"));
        }
    }
    o.insert("module".into(), module.into());
    Ok(v.to_string())
}

/// OWNER-SESSION-GUARD-1: the refusal for an agent or script that would `action` the owner's own session `rec`, or None
/// when the session is not owner-owned. Reading it and mailing it stay open (mail is the owner's inbox channel).
pub fn owner_session_refusal(action: &str, rec: &SessionRecord) -> Option<String> {
    rec.is_owner_owned().then(|| {
        format!(
            "{action} refused: session {} is the owner's own session (OWNER-SESSION-GUARD-1); agents and scripts may read it and mail it, but only the owner may {action} it",
            rec.id
        )
    })
}

/// Session frames that control a session (end, remove, restart, prompt, queue into, interrupt or swap it).
const CONTROLS: [&str; 8] = [
    crate::wire::PROMPT,
    crate::wire::QUEUE_ADD,
    crate::wire::QUEUE_FORCE,
    crate::wire::INTERRUPT,
    crate::wire::KILL,
    crate::wire::SESSION_DELETE,
    infantry_protocol::frames::SESSION_RESTART,
    infantry_protocol::frames::SESSION_SWAP,
];

/// Whether [ty] is a frame that controls a session (see [owner_frame_refusal]).
pub fn is_control(ty: &str) -> bool {
    CONTROLS.contains(&ty)
}

/// OWNER-SESSION-GUARD-1 for a frame a plugin (or a script through it) sends: a control frame aimed at an owner-owned
/// session is refused, whoever the plugin works for. The owner's own client never comes this way.
pub fn owner_frame_refusal(ty: &str, data: &str, frame_session: Option<&str>, records: &[SessionRecord]) -> Option<String> {
    if !CONTROLS.contains(&ty) {
        return None;
    }
    let named = |k: &str| serde_json::from_str::<Value>(data).ok().and_then(|v| v.get(k).and_then(Value::as_str).map(str::to_string));
    let target = match ty {
        t if t == crate::wire::KILL || t == crate::wire::SESSION_DELETE || t == crate::wire::INTERRUPT => kill_target(frame_session, data),
        t if t == infantry_protocol::frames::SESSION_RESTART || t == infantry_protocol::frames::SESSION_SWAP => named("sessionId").or_else(|| frame_session.map(str::to_string)),
        _ => frame_session.map(str::to_string),
    }?;
    let target = target.trim();
    records.iter().find(|r| r.id == target).and_then(|r| owner_session_refusal(ty, r))
}

/// GUARD-SCOPE-1: one scoped operation an agent session asks for, on any surface (a plugin frame, an MCP tool call,
/// a raw `/ws` frame). Kill and restart targets are full session ids (see [resolve]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op<'a> {
    /// A new session whose spawner is the caller: one level deeper than the caller.
    Spawn,
    /// End or remove a session (`kill`, `session_delete`, `infantry_kill`, `infantry_session_remove`).
    Kill(&'a str),
    /// Restart a session's conversation: the kill rule, except that a session may restart itself.
    Restart(&'a str),
    /// Reach a project by id (`projectId` of a create, a spawn or a board read).
    Project(&'a str),
}

/// The agent session asking. Role and project come from its session record; the claims (what its client says) are
/// read only when the record has none.
#[derive(Debug, Clone, Copy, Default)]
pub struct Who<'a> {
    pub session: &'a str,
    pub role_claim: Option<&'a str>,
    pub project_claim: Option<&'a str>,
}

/// The limits [authorize] applies.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// `limits.concurrency.maxDepth`, narrowed by the caller's MCP bridge `maxDepth` when it set a lower one.
    pub max_depth: i64,
    /// GUARD-SCOPE-1: the MCP tools and the raw `/ws` frames had no project scope, and let a pm with no project kill
    /// any session. Kept on those surfaces so the PM flow does not change: a pm may reach another project, and a pm
    /// whose record has no project may end any non-owner session. Plugin frames keep the stricter rule (false).
    pub pm_as_before: bool,
}

impl Limits {
    /// Plugin frames (`frame_request`): the rules of [refusal].
    pub fn frames(max_depth: i64) -> Limits {
        Limits { max_depth, pm_as_before: false }
    }
    /// MCP tool calls and raw `/ws` frames.
    pub fn surfaces(max_depth: i64) -> Limits {
        Limits { max_depth, pm_as_before: true }
    }
}

/// The depth limit in force: the setting's value (else [MAX_DEPTH]), lowered by a bridge's own `maxDepth`. A bridge can
/// only narrow the limit, never widen it.
pub fn max_depth(setting: Option<&Value>, bridge: Option<i64>) -> i64 {
    let set = setting.and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).unwrap_or(MAX_DEPTH);
    bridge.filter(|b| *b >= 0).map_or(set, |b| b.min(set))
}

/// The full session id for `want` (an exact id, else a unique prefix, as the tools accept); None when none or several match.
pub fn resolve<'a>(want: &str, records: &'a [SessionRecord]) -> Option<&'a str> {
    let want = want.trim();
    if want.is_empty() {
        return None;
    }
    if let Some(r) = records.iter().find(|r| r.id == want) {
        return Some(&r.id);
    }
    let mut hits = records.iter().filter(|r| r.id.starts_with(want));
    match (hits.next(), hits.next()) {
        (Some(r), None) => Some(&r.id),
        _ => None,
    }
}

/// GUARD-SCOPE-1: whether `who` may do `op`; the refusal starts with `what` (the frame or tool name). The one rule
/// behind [refusal] (plugin frames), [ops_refusal] (the MCP `ToolsUnit`) and [ws_refusal] (`server::answer`).
pub fn authorize(what: &str, op: Op, who: &Who, records: &[SessionRecord], lim: Limits) -> Result<(), String> {
    let me = who.session;
    let rec = records.iter().find(|r| r.id == me);
    let claim = |c: Option<&'_ str>| c.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let role = rec.and_then(|r| blank(&r.role)).map(str::to_string).or_else(|| claim(who.role_claim)).map(|r| r.to_lowercase());
    let role_str = role.as_deref().unwrap_or("worker");
    let own_project = rec.and_then(|r| blank(&r.project_id)).map(str::to_string).or_else(|| claim(who.project_claim));
    let privileged = PRIVILEGED_ROLES.contains(&role_str);
    match op {
        Op::Project(named) => {
            let named = named.trim();
            let crosses = CROSS_PROJECT_ROLES.contains(&role_str) || (lim.pm_as_before && privileged);
            match own_project.as_deref() {
                // `all` on the tools is answered by the tool's own pm check; a plugin frame keeps the old rule.
                Some(own) if !crosses && !named.is_empty() && !(lim.pm_as_before && named == "all") && named != own => {
                    Err(format!("{what} refused: project '{named}' is not this session's project '{own}'; a {role_str} may not reach another project"))
                }
                _ => Ok(()),
            }
        }
        Op::Spawn => {
            let here = depth_of(me, records);
            let child = here + 1;
            if child > lim.max_depth {
                return Err(format!(
                    "{what} refused: depth limit. Session {me} runs at depth {here}, so the new session would be at depth {child}, above the maximum of {} ({MAX_DEPTH_KEY})",
                    lim.max_depth
                ));
            }
            Ok(())
        }
        Op::Kill(target) | Op::Restart(target) => {
            if target == me {
                if matches!(op, Op::Restart(_)) {
                    return Ok(());
                }
                return Err(format!("{what} refused: session {target} is this session itself; an agent may not kill its own session. End your turn instead, or ask the owner to stop it."));
            }
            let t = records.iter().find(|r| r.id == target);
            if t.and_then(|t| blank(&t.spawner_session_id)) == Some(me) {
                return Ok(());
            }
            if privileged {
                let theirs = t.and_then(|t| blank(&t.project_id));
                return match own_project.as_deref() {
                    Some(own) if theirs == Some(own) => Ok(()),
                    None if lim.pm_as_before => Ok(()),
                    own => Err(format!(
                        "{what} refused: session {target} belongs to project '{}', not this session's project '{}'; a pm may only kill sessions in its own project",
                        theirs.unwrap_or("none"),
                        own.unwrap_or("none")
                    )),
                };
            }
            Err(format!("{what} refused: session {target} was not spawned by this session ({me}); a {role_str} may only kill sessions it spawned itself"))
        }
    }
}

/// Why `caller` may not send this frame, or None when it may.
pub fn refusal(ty: &str, data: &str, frame_session: Option<&str>, ctx: Option<&CallContext>, records: &[SessionRecord], max_depth: i64) -> Option<String> {
    let me = caller_session(ctx)?;
    let who = Who { session: me, role_claim: ctx.and_then(|c| blank(&c.client_role)), project_claim: ctx.and_then(|c| blank(&c.client_project_id)) };
    let lim = Limits::frames(max_depth);
    let named = serde_json::from_str::<Value>(data).ok().and_then(|v| v.get("projectId").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));
    if let Some(named) = named.as_deref() {
        if let Err(why) = authorize(ty, Op::Project(named), &who, records, lim) {
            return Some(why);
        }
    }
    if SPAWNS.contains(&ty) {
        if let Err(why) = authorize(ty, Op::Spawn, &who, records, lim) {
            return Some(why);
        }
    }
    if KILLS.contains(&ty) {
        let target = kill_target(frame_session, data)?;
        return authorize(ty, Op::Kill(&target), &who, records, lim).err();
    }
    None
}

/// GUARD-SCOPE-1: the first refusal among `ops` (one tool call's scoped operations, see `agent_tools::scoped_ops`), or None.
pub fn ops_refusal(what: &str, ops: &[Op], who: &Who, records: &[SessionRecord], lim: Limits) -> Option<String> {
    ops.iter().find_map(|op| authorize(what, *op, who, records, lim).err())
}

/// GUARD-SCOPE-1: why the agent session `me` may not send this raw `/ws` frame (its CLI's `infantry kill`, `session rm`,
/// `restart`, a bare `new`), or None. `ticket_start` is no Spawn: the board's worker has no spawner (depth 0).
pub fn ws_refusal(ty: &str, data: &str, frame_session: Option<&str>, me: &str, records: &[SessionRecord], max_depth: i64) -> Option<String> {
    let who = Who { session: me, ..Default::default() };
    let lim = Limits::surfaces(max_depth);
    let named = |k: &str| serde_json::from_str::<Value>(data).ok().and_then(|v| v.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));
    let full = |t: String| resolve(&t, records).map(str::to_string).unwrap_or(t);
    let check = |op: Op| authorize(ty, op, &who, records, lim).err();
    if ty == crate::wire::NEW {
        return named("projectId").and_then(|p| check(Op::Project(&p))).or_else(|| check(Op::Spawn));
    }
    if KILLS.contains(&ty) {
        return kill_target(frame_session, data).map(full).and_then(|t| check(Op::Kill(&t)));
    }
    if ty == infantry_protocol::frames::SESSION_RESTART {
        return named("sessionId").or_else(|| frame_session.map(str::to_string)).map(full).and_then(|t| check(Op::Restart(&t)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, spawner: Option<&str>, role: Option<&str>, project: &str) -> SessionRecord {
        let mut v = serde_json::json!({ "id": id, "projectId": project, "provider": "claude", "workingDir": ".", "spawnedAt": 0, "lastHeartbeat": 0, "state": "IDLE" });
        if let Some(s) = spawner {
            v["spawnerSessionId"] = s.into();
        }
        if let Some(r) = role {
            v["role"] = r.into();
        }
        serde_json::from_value(v).unwrap()
    }

    fn by(id: &str) -> CallContext {
        CallContext { client_session_id: Some(id.into()), ..Default::default() }
    }

    #[test]
    fn a_plugin_reads_only_its_own_secret() {
        let own = own_secret_request("plugin_secret_get", "Acme_X", r#"{"field":"TOKEN"}"#).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&own).unwrap(), serde_json::json!({ "module": "Acme_X", "field": "TOKEN" }));
        assert!(own_secret_request("plugin_secret_get", "Acme_X", r#"{"module":"acme_x","field":"T"}"#).is_ok());
        assert!(own_secret_request("plugin_secret_get", "Acme_X", r#"{"module":"Other_Y","field":"T"}"#).unwrap_err().contains("only its own"));
        assert!(own_secret_request("plugin_secret_get", "Acme_X", "[1]").is_err() && own_secret_request("plugin_secret_get", "Acme_X", "{").is_err());
    }

    #[test]
    fn owner_and_plugin_work_are_not_scoped() {
        assert_eq!(refusal("kill", "x", None, None, &[], 1), None);
        assert_eq!(refusal("kill", "x", None, Some(&CallContext::default()), &[], 1), None);
    }

    #[test]
    fn plugin_frames_never_control_an_owner_session() {
        let mut a = rec("a", None, Some("assistant"), "");
        a.global = true;
        let mut o = rec("o", None, Some("dev"), "p");
        o.owner_owned = true;
        let rs = vec![a, o, rec("w", None, Some("dev"), "p")];
        for (ty, data, sid) in [
            ("kill", "a force", None),
            ("session_delete", "", Some("o")),
            ("prompt", "hi", Some("a")),
            ("queue_add", "hi", Some("o")),
            ("interrupt", "a", None),
            ("session_restart", r#"{"sessionId":"o"}"#, None),
        ] {
            let why = owner_frame_refusal(ty, data, sid, &rs).unwrap_or_else(|| panic!("{ty} must be refused"));
            assert!(why.contains("OWNER-SESSION-GUARD-1") && why.starts_with(ty), "{why}");
        }
        assert_eq!(owner_frame_refusal("kill", "w", None, &rs), None);
        assert_eq!(owner_frame_refusal("sessions", "", Some("a"), &rs), None);
        assert_eq!(owner_frame_refusal("replay_request", "", Some("a"), &rs), None);
    }

    #[test]
    fn depth_kill_and_project_rules() {
        let rs = vec![rec("pm", None, Some("pm"), "p"), rec("w", Some("pm"), Some("dev"), "p"), rec("o", None, Some("dev"), "q")];
        assert_eq!(depth_of("w", &rs), 1);
        assert_eq!(refusal("new", "{}", None, Some(&by("pm")), &rs, 1), None);
        assert!(refusal("new", "{}", None, Some(&by("w")), &rs, 1).unwrap().contains("depth limit"));
        assert!(refusal("kill", "", Some("w"), Some(&by("w")), &rs, 1).unwrap().contains("itself"));
        assert_eq!(refusal("kill", "w", None, Some(&by("pm")), &rs, 1), None);
        assert!(refusal("kill", "o", None, Some(&by("pm")), &rs, 1).unwrap().contains("own project"));
        assert!(refusal("session_delete", "pm", None, Some(&by("w")), &rs, 1).unwrap().contains("not spawned by"));
        assert!(refusal("ticket_list", r#"{"projectId":"q"}"#, None, Some(&by("w")), &rs, 1).unwrap().contains("another project"));
        assert_eq!(refusal("ticket_list", r#"{"projectId":"p"}"#, None, Some(&by("w")), &rs, 1), None);
    }

    #[test]
    fn max_depth_is_the_setting_lowered_by_the_bridge() {
        assert_eq!(max_depth(None, None), MAX_DEPTH);
        assert_eq!(max_depth(Some(&serde_json::json!(3)), None), 3);
        assert_eq!(max_depth(Some(&serde_json::json!("2")), None), 2);
        assert_eq!(max_depth(Some(&serde_json::json!(3)), Some(1)), 1, "a bridge narrows");
        assert_eq!(max_depth(Some(&serde_json::json!(1)), Some(5)), 1, "a bridge never widens");
        assert_eq!(max_depth(None, Some(0)), 0);
        assert_eq!(max_depth(None, Some(-1)), MAX_DEPTH);
    }

    /// GUARD-SCOPE-1: a raw `/ws` frame from an agent's connection (`infantry kill` from its shell).
    #[test]
    fn ws_frames_from_an_agent_are_scoped() {
        let rs = vec![rec("pm", None, Some("pm"), "p"), rec("w", None, Some("dev"), "p"), rec("kid", Some("w"), Some("dev"), "p"), rec("other", None, Some("dev"), "q")];
        let ws = |ty: &str, data: &str, sid: Option<&str>, me: &str| ws_refusal(ty, data, sid, me, &rs, 1);
        assert_eq!(ws("kill", "w", None, "pm"), None);
        assert_eq!(ws("session_delete", "", Some("w"), "pm"), None);
        assert_eq!(ws("kill", "kid", None, "w"), None, "its own child");
        assert!(ws("kill", "pm force", None, "w").unwrap().starts_with("kill refused: session pm was not spawned by"));
        assert!(ws("kill", "other", None, "pm").unwrap().contains("own project"));
        assert!(ws("kill", "ot", None, "pm").unwrap().contains("session other"), "a prefix resolves");
        assert!(ws("session_restart", r#"{"sessionId":"pm"}"#, None, "w").is_some());
        assert_eq!(ws("session_restart", r#"{"sessionId":"w"}"#, None, "w"), None);
        assert!(ws("new", "{}", None, "kid").unwrap().contains("depth limit"));
        assert_eq!(ws("new", "{}", None, "w"), None);
        assert!(ws("new", r#"{"projectId":"q"}"#, None, "w").unwrap().contains("another project"));
        assert_eq!(ws("ticket_start", "{}", None, "kid"), None, "starting a ticket never deepens");
        assert_eq!(ws("prompt", "hi", Some("other"), "w"), None);
    }
}
