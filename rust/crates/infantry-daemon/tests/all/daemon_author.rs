// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! DAEMON-AUTHOR-1: a comment the daemon writes itself (a hook trip, a guard refusal, a script run by a hook) is
//! authored `daemon`, never `owner`; the human owner's own call stays `owner`; a daemon note repeated on the same
//! ticket (a sweep after every restart) is stored once.
use infantry_daemon::harness::stub::Stub;
use infantry_daemon::sessions::{Config, Daemon};
use infantry_scripting::host::{ScriptHost, ToolInvoker};
use serde_json::{json, Map, Value};
use std::sync::Arc;

struct Fixture {
    dir: std::path::PathBuf,
    _daemon: Arc<Daemon>,
    c: Arc<infantry_daemon::compose::Composed>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn fixture() -> Fixture {
    let dir = std::env::temp_dir().join(format!("infantry-daemon-author-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let daemon = Daemon::new(Arc::new(Stub::default()), Config::new(dir.clone(), dir.clone())).unwrap();
    let c = infantry_daemon::compose::build(&daemon, &dir).unwrap();
    Fixture { dir, _daemon: daemon, c }
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn call(f: &Fixture, tool: &str, a: Value, inv: &ToolInvoker) -> String {
    let r = f.c.tools.invoke(tool, &args(a), inv);
    assert!(!r.is_error, "{tool}: {}", r.text);
    r.text
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_comment_is_authored_daemon_and_a_repeat_is_stored_once() {
    let f = fixture();
    let owner = ToolInvoker { owner: true, ..Default::default() };
    let hook = ToolInvoker::automation(Some("p1"), "script-hooks");
    let created = call(&f, "infantry_ticket_create", json!({"title": "author probe", "projectId": "p1"}), &owner);
    let id = created.split_whitespace().find(|w| w.starts_with("ticket-")).map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-').to_string());
    let id = id.unwrap_or_else(|| panic!("a ticket id in: {created}"));

    let trip = "Hook 'needs-owner-alert' (on ticket.commented) did not run: rate limit. Script 'needs-owner-alert' was NOT run.";
    call(&f, "infantry_ticket_comment", json!({"ticketId": id, "kind": "note", "state": "resolved", "body": trip}), &hook);
    call(&f, "infantry_ticket_comment", json!({"ticketId": id, "kind": "note", "body": "the owner speaks"}), &owner);
    // The same daemon note again (the next sweep, the next daemon start): folded into the first.
    call(&f, "infantry_ticket_comment", json!({"ticketId": id, "kind": "note", "state": "resolved", "body": trip}), &hook);
    // The owner repeating themselves means it: stored again.
    call(&f, "infantry_ticket_comment", json!({"ticketId": id, "kind": "note", "body": "the owner speaks"}), &owner);

    let all = call(&f, "infantry_ticket_comments", json!({"ticketId": id, "which": "all", "detail": "full"}), &owner);
    let lines: Vec<&str> = all.lines().filter(|l| l.contains(" by ")).collect();
    let trips: Vec<&&str> = lines.iter().filter(|l| l.contains("was NOT run")).collect();
    assert_eq!(trips.len(), 1, "one daemon note, not one per repeat:\n{all}");
    assert!(trips[0].contains(" by daemon "), "a hook's comment is authored daemon, not owner:\n{all}");
    let owners: Vec<&&str> = lines.iter().filter(|l| l.contains("the owner speaks")).collect();
    assert_eq!(owners.len(), 2, "{all}");
    assert!(owners.iter().all(|l| l.contains(" by owner ")), "the human owner stays owner:\n{all}");
}
