// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! Light proof: a lane hook stored in a project's hooks.json runs its script on the matching event.
use infantry_scripting::dispatcher::ScriptDispatcher;
use infantry_scripting::engine::ScriptEngines;
use infantry_scripting::hooks::{HookEvent, HookOn, HookStore, HooksConfig, ScriptHooks};
use infantry_scripting::host::{FakeHost, ToolInvoker};
use infantry_scripting::runlog::ScriptRunLog;
use infantry_scripting::store::{ProjectDirs, ScriptStore};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;

#[test]
fn hook_on_parse() {
    assert_eq!(HookOn::parse("lane  enter Done").unwrap(), HookOn::Lane { lane: "done".into(), exit: false });
    assert_eq!(HookOn::parse("every 30s").unwrap(), HookOn::Every(30));
    assert!(HookOn::parse("ticket.*").is_ok());
    assert!(HookOn::parse("Bad Event").is_err());
}

#[test]
fn lane_hook_runs_its_script() {
    let tmp = tempfile::tempdir().unwrap();
    let infantry = tmp.path().join(".infantry");
    std::fs::create_dir_all(infantry.join("scripts")).unwrap();
    std::fs::write(infantry.join("scripts/note.lua"), "ih.call('infantry_ticket_comment', {ticketId = input.args.ticketId, body = 'to ' .. input.args.lane})").unwrap();
    let dir = infantry.clone();
    let dirs: ProjectDirs = Arc::new(move |p: &str| (p == "p1").then(|| dir.clone()));
    let engines = ScriptEngines::standard();
    let exts = engines.extensions();
    let scripts = ScriptStore::new(dirs.clone(), Arc::new(move || exts.clone()));
    let store = Arc::new(HookStore::new(dirs, None));
    let host = FakeHost::new(&["infantry_ticket_comment", "infantry_ticket_get"]);
    let probe = host.clone();
    let dispatcher = ScriptDispatcher::new(Arc::new(host), Arc::new(BTreeMap::new), Arc::new(|| 3));
    let cfg = HooksConfig { projects: Arc::new(|| vec!["p1".to_string()]), ..HooksConfig::default() };
    let hooks = Arc::new(ScriptHooks::new(store.clone(), scripts, engines, dispatcher, Arc::new(ScriptRunLog::default()), cfg));
    let tools_hook = infantry_scripting::hooks::Hook::new("n1", HookOn::parse("lane enter done").unwrap(), "note");
    store.add("p1", tools_hook).unwrap();

    hooks.on_event(HookEvent::new("ticket.moved", json!({"ticketId": "t-1", "projectId": "p1", "from": "review", "to": "done"})));
    hooks.on_event(HookEvent::new("ticket.moved", json!({"ticketId": "t-1", "projectId": "p1", "from": "todo", "to": "review"})));
    hooks.on_event(HookEvent::new("ticket.moved", json!({"ticketId": "t-2", "projectId": "other", "from": "review", "to": "done"})));

    let comments = probe.named("infantry_ticket_comment");
    assert_eq!(comments.len(), 1, "{:?}", probe.calls());
    assert_eq!(comments[0]["body"], json!("to done"));
}

/// SETTINGS-EVENT-1: a hook on the old singular `setting.changed` (worker-cap.lua) fires on the canonical
/// `settings.changed` every settings write emits; a hook on the canonical name still matches only it.
#[test]
fn setting_changed_hook_fires_on_settings_changed() {
    let p = serde_json::Map::new();
    let alias = HookOn::parse("setting.changed").unwrap();
    assert!(alias.matches("settings.changed", &p));
    assert!(alias.matches("setting.changed", &p));
    let canon = HookOn::parse("settings.changed").unwrap();
    assert!(canon.matches("settings.changed", &p));
    assert!(!canon.matches("setting.changed", &p));
    assert!(!alias.matches("settings.changedx", &p));
}

/// HOOK-PROJECT-1 (ticket 19d59f5a): an event that carries only `ticketId` (ticket.commented) finds its project by
/// reading the ticket in its JSON form (`detail: full`); the tool's default text summary never parsed, so no project hook
/// ran on a real comment.
#[test]
fn a_ticket_only_event_reads_the_ticket_as_json_to_find_its_project() {
    let tmp = tempfile::tempdir().unwrap();
    let infantry = tmp.path().join(".infantry");
    std::fs::create_dir_all(infantry.join("scripts")).unwrap();
    std::fs::write(infantry.join("scripts/note.lua"), "ih.call('infantry_ticket_comment', {ticketId = input.args.ticketId, body = 'seen'})").unwrap();
    let dir = infantry.clone();
    let dirs: ProjectDirs = Arc::new(move |p: &str| (p == "p1").then(|| dir.clone()));
    let engines = ScriptEngines::standard();
    let exts = engines.extensions();
    let scripts = ScriptStore::new(dirs.clone(), Arc::new(move || exts.clone()));
    let store = Arc::new(HookStore::new(dirs, None));
    let host = FakeHost::new(&["infantry_ticket_comment", "infantry_ticket_get"]).answer("infantry_ticket_get", r#"{"id":"t-1","projectId":"p1"}"#);
    let probe = host.clone();
    let dispatcher = ScriptDispatcher::new(Arc::new(host), Arc::new(BTreeMap::new), Arc::new(|| 3));
    let cfg = HooksConfig { projects: Arc::new(|| vec!["p1".to_string()]), ..HooksConfig::default() };
    let hooks = Arc::new(ScriptHooks::new(store.clone(), scripts, engines, dispatcher, Arc::new(ScriptRunLog::default()), cfg));
    store.add("p1", infantry_scripting::hooks::Hook::new("c1", HookOn::parse("ticket.commented").unwrap(), "note")).unwrap();

    hooks.on_event(HookEvent::new("ticket.commented", json!({"ticketId": "t-1", "commentId": "c-1"})));

    let gets = probe.named("infantry_ticket_get");
    assert!(!gets.is_empty() && gets.iter().all(|a| a["detail"] == json!("full")), "the ticket is read as JSON: {gets:?}");
    assert_eq!(probe.named("infantry_ticket_comment").len(), 1, "the project hook ran: {:?}", probe.calls());
}

/// DAEMON-AUTHOR-1: a hook's own calls (its trip notice, its script's actions) carry the daemon identity: owner
/// permissions, but `system`, so the board writes them as `daemon`, never as the owner. The owner's app call does not.
#[test]
fn a_hook_runs_and_reports_as_the_daemon_not_the_owner() {
    let auto = ToolInvoker::automation(Some("p1"), "script-hooks");
    assert!(auto.owner && auto.system, "{auto:?}");
    assert!(!ToolInvoker::agent("s1", "dev", Some("p1"), "x").system);
    assert!(!ToolInvoker { owner: true, ..Default::default() }.system, "the human owner is not the daemon");

    let tmp = tempfile::tempdir().unwrap();
    let infantry = tmp.path().join(".infantry");
    std::fs::create_dir_all(infantry.join("scripts")).unwrap();
    std::fs::write(infantry.join("scripts/quiet.lua"), "local x = 1").unwrap();
    let dir = infantry.clone();
    let dirs: ProjectDirs = Arc::new(move |p: &str| (p == "p1").then(|| dir.clone()));
    let engines = ScriptEngines::standard();
    let exts = engines.extensions();
    let scripts = ScriptStore::new(dirs.clone(), Arc::new(move || exts.clone()));
    let store = Arc::new(HookStore::new(dirs, None));
    let host = FakeHost::new(&["infantry_ticket_comment", "infantry_ticket_get", "infantry_attention_raise"]);
    let probe = host.clone();
    let dispatcher = ScriptDispatcher::new(Arc::new(host), Arc::new(BTreeMap::new), Arc::new(|| 3));
    let cfg = HooksConfig { projects: Arc::new(|| vec!["p1".to_string()]), ..HooksConfig::default() };
    let hooks = Arc::new(ScriptHooks::new(store.clone(), scripts, engines, dispatcher, Arc::new(ScriptRunLog::default()), cfg));
    let hook = infantry_scripting::hooks::Hook::new("q1", HookOn::parse("ticket.commented").unwrap(), "quiet");
    assert!(hooks.invoker_of("p1", &hook).system, "a project hook's script runs as the daemon");
    store.add("p1", hook).unwrap();
    for _ in 0..25 {
        hooks.on_event(HookEvent::new("ticket.commented", json!({"ticketId": "t-1", "projectId": "p1"})));
    }
    let calls = probe.calls.lock().unwrap().clone();
    assert!(calls.iter().all(|(n, _, _)| n != "infantry_ticket_comment"), "a trip is never a ticket comment: {calls:?}");
    let trips: Vec<_> = calls.iter().filter(|(n, _, _)| n == "infantry_attention_raise").collect();
    assert_eq!(trips.len(), 1, "one notice per hook per window, not one per event: {calls:?}");
    assert_eq!(trips[0].1["outcome"], json!("hook_refused"));
    assert!(trips.iter().all(|(_, _, inv)| inv.system), "the trip notice is the daemon's: {trips:?}");
}
