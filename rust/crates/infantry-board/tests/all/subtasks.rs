// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! SUBTASKS-1: a ticket's steps are real subtasks. The ticket closes only when every subtask is done (with proof) or waived.
use super::*;

use infantry_board::subtasks::{Subtask, SubtaskAct, SubtaskActor};
use infantry_board::tools::{call, Caller, Ctx};
use infantry_orchestrator_api::dto::{CommentAdd, CommentAuthor};
use serde_json::{json, Map, Value};

fn tool(d: &Dispatcher, name: &str, a: Value, who: &Caller) -> Result<String, String> {
    let publish = |_e: infantry_protocol::Envelope| {};
    let state = |_s: &str| -> Option<String> { None };
    let ctx = Ctx { work: d, publish: &publish, session_state: &state };
    let m: Map<String, Value> = a.as_object().cloned().unwrap();
    call(&ctx, name, &m, who).expect("a board tool")
}

fn worker() -> Caller {
    Caller { session_id: Some("s1".into()), project_id: Some("p1".into()), ..Default::default() }
}
fn pm() -> Caller {
    Caller { session_id: Some("pm-1".into()), role: Some("pm".into()), project_id: Some("p1".into()), ..Default::default() }
}
fn owner() -> Caller {
    Caller { owner: true, ..Default::default() }
}

const ID: &str = "ticket-0000000a";

/// A started ticket (worker session s1) with three subtasks, made through the MCP create tool.
fn started(tag: &str, convert: bool) -> (Fixture, Arc<FakeLauncher>, Arc<Dispatcher>, infantry_board::LocalOrchestrator) {
    let (f, l, d, o) = setup(tag, StaticEnv { lead_mail: true, convert_numbered: convert, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID]);
    tool(
        &d,
        "infantry_ticket_create",
        json!({"title": "Steps", "projectId": "p1", "role": "backend", "subtasks": [{"title": "BASE"}, {"title": "READ", "text": "read the files"}, {"title": "MODEL"}]}),
        &pm(),
    )
    .unwrap();
    start_by(&o, ID, "lead-1");
    (f, l, d, o)
}

fn list(d: &Dispatcher) -> Vec<Subtask> {
    d.board().subtasks_of(ID)
}

fn status_of(o: &infantry_board::LocalOrchestrator) -> String {
    block_on(o.get(ID.into())).unwrap().status
}

fn done(d: &Dispatcher, who: &Caller, n: &str, proof: &str) -> Result<String, String> {
    tool(d, "infantry_subtask_done", json!({"ticketId": ID, "subtaskId": n, "proof": proof}), who)
}

fn worker_author() -> CommentAuthor {
    CommentAuthor { kind: CommentAuthor::SESSION.into(), session_id: Some("s1".into()), agent_id: None }
}

// ---- 3. the model and the migration -------------------------------------------------------------------------------

#[test]
fn an_old_database_upgrades_and_keeps_its_tickets() {
    use infantry_board::{Board, StaticEnv};
    let f = fixture("subtasks-migrate", kotlin_daemon_env());
    f.env.push_ids(&["ticket-0000000a", "ticket-0000000b"]);
    save(&f.orch, r#"{"title":"Old one","projectId":"p1"}"#);
    save(&f.orch, r#"{"title":"Old two","projectId":"p1"}"#);
    let path = f.tmp.path.clone();
    drop(f.orch);
    drop(f.board);
    // Make it a version-1 board database: no subtasks table, the board module at storage version 1.
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute("DROP TABLE infantry_board_subtasks", []).unwrap();
        c.execute("UPDATE plugin_storage_versions SET version = 1 WHERE module = 'Infantry_Board'", []).unwrap();
        let v: i64 = c.query_row("SELECT version FROM plugin_storage_versions WHERE module = 'Infantry_Board'", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 1);
    }
    let db = Arc::new(infantry_core::db::Db::open(&path).unwrap());
    let board = Board::new(db, Arc::new(StaticEnv::default()));
    let v: i64 = board.db().read(|c| c.query_row("SELECT version FROM plugin_storage_versions WHERE module = 'Infantry_Board'", [], |r| r.get(0))).unwrap();
    assert_eq!(v, 2, "the board storage is at version 2");
    assert_eq!(board.list(None, None).unwrap().len(), 2, "both old tickets are kept");
    let a = board.subtask_store().unwrap().add("ticket-0000000a", "first", "", "t", 1).unwrap();
    assert_eq!((a.position, a.state.as_str()), (1, "open"));
}

// ---- 4. the rules -------------------------------------------------------------------------------------------------

#[test]
fn rule_a_ticket_with_open_subtasks_cannot_complete() {
    let (_f, _l, d, o) = started("subtasks-gate", false);
    done(&d, &worker(), "1", "commit abc").unwrap();
    let err = d.complete(ID, "all finished, commit abc", worker_author(), true).err().expect("refused").to_string();
    assert!(err.contains("2 subtask(s) not done") && err.contains("#2 [open] READ") && err.contains("#3 [open] MODEL") && !err.contains("BASE"), "{err}");
    assert_eq!(status_of(&o), "in_progress");
    // the text is kept as an issue comment
    let kinds: Vec<String> = block_on(o.comments(infantry_orchestrator_api::CommentQuery { ticket_id: ID.into(), which: Some("all".into()), kind: Some("issue".into()), limit: None })).unwrap().into_iter().map(|c| c.body).collect();
    assert!(kinds.iter().any(|b| b.contains("all finished")), "{kinds:?}");
    // a blocked subtask also keeps it open
    tool(&d, "infantry_subtask_block", json!({"ticketId": ID, "subtaskId": "2", "reason": "no access"}), &worker()).unwrap();
    done(&d, &worker(), "3", "commit def").unwrap();
    let err = d.complete(ID, "done now", worker_author(), true).err().expect("refused").to_string();
    assert!(err.contains("#2 [blocked] READ"), "{err}");
    // the ticket_done frame path obeys the same gate
    let e = block_on(o.done(TicketDone { ticket_id: ID.into(), session_id: "s1".into(), summary: "done".into(), stop_worker: false })).unwrap_err().to_string();
    assert!(e.contains("not done"), "{e}");
    assert_eq!(status_of(&o), "in_progress");
}

#[test]
fn rule_marking_done_needs_a_non_empty_proof() {
    let (_f, _l, d, _o) = started("subtasks-proof", false);
    for bad in ["", "   "] {
        let e = done(&d, &worker(), "1", bad).unwrap_err();
        assert!(e.contains("needs a proof"), "{e}");
    }
    let e = tool(&d, "infantry_subtask_done", json!({"ticketId": ID, "subtaskId": "1"}), &worker()).unwrap_err();
    assert!(e.contains("proof"), "{e}");
    assert_eq!(list(&d)[0].state, "open");
    done(&d, &worker(), "1", "cargo test: 3 passed").unwrap();
    let s = &list(&d)[0];
    assert_eq!((s.state.as_str(), s.proof.as_deref()), ("done", Some("cargo test: 3 passed")));
    assert_eq!(s.changed_by, "s1");
}

#[test]
fn rule_only_the_pm_or_owner_waives_or_reopens_and_a_worker_acts_only_on_its_own_ticket() {
    let (_f, _l, d, o) = started("subtasks-who", false);
    let w = tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "1", "reason": "not needed"}), &worker()).unwrap_err();
    assert!(w.contains("only the PM or the owner"), "{w}");
    let w = tool(&d, "infantry_subtask_reopen", json!({"ticketId": ID, "subtaskId": "1"}), &worker()).unwrap_err();
    assert!(w.contains("only the PM or the owner"), "{w}");
    // a reason is required
    let e = tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "1", "reason": " "}), &pm()).unwrap_err();
    assert!(e.contains("needs a reason"), "{e}");
    tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "1", "reason": "not needed"}), &pm()).unwrap();
    assert_eq!(list(&d)[0].state, "waived");
    tool(&d, "infantry_subtask_reopen", json!({"ticketId": ID, "subtaskId": "1"}), &owner()).unwrap();
    assert_eq!(list(&d)[0].state, "open");
    // another worker (not this ticket's session) can neither mark done nor block
    let other = Caller { session_id: Some("s9".into()), ..Default::default() };
    for e in [
        done(&d, &other, "1", "proof").unwrap_err(),
        tool(&d, "infantry_subtask_block", json!({"ticketId": ID, "subtaskId": "1", "reason": "x"}), &other).unwrap_err(),
    ] {
        assert!(e.contains("its own in_progress ticket"), "{e}");
    }
    assert_eq!(status_of(&o), "in_progress");
}

#[test]
fn rule_all_done_or_waived_completes_and_the_last_subtask_closes_the_ticket() {
    let (_f, _l, d, o) = started("subtasks-complete", false);
    done(&d, &worker(), "1", "commit a").unwrap();
    tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "2", "reason": "covered by 1"}), &pm()).unwrap();
    assert_eq!(status_of(&o), "in_progress", "one subtask is still open");
    let out = done(&d, &worker(), "3", "commit c").unwrap();
    assert!(out.contains("the ticket is completed"), "{out}");
    assert_eq!(status_of(&o), "done", "the ticket closed itself on the last subtask");
    // and a ticket with all done/waived completes by a done comment as today
    let (_f2, _l2, d2, o2) = started("subtasks-complete2", false);
    for n in ["1", "2"] {
        tool(&d2, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": n, "reason": "n/a"}), &owner()).unwrap();
    }
    // not the last one, so no auto close; a done comment by the worker would be refused (3 is open); finish 3 by a comment-free path
    let c = d2.complete(ID, "x", worker_author(), true);
    assert!(c.is_err());
    done(&d2, &worker(), "3", "p").unwrap();
    assert_eq!(block_on(o2.get(ID.into())).unwrap().status, "done");
}

#[test]
fn rule_a_forced_move_to_done_is_pm_only_and_logged_and_a_worker_never_gets_past() {
    let (_f, _l, d, o) = started("subtasks-force", false);
    // the worker: refused, force or not (the tool refuses force from a worker, the move refuses the worker)
    let e = tool(&d, "infantry_ticket_move", json!({"ticketId": ID, "status": "done"}), &worker()).unwrap_err();
    assert!(e.contains("A worker finishes the subtasks"), "{e}");
    let e = tool(&d, "infantry_ticket_move", json!({"ticketId": ID, "status": "done", "force": true}), &worker()).unwrap_err();
    assert!(e.contains("only the PM or the owner"), "{e}");
    // the PM without force: refused, naming the way out
    let e = tool(&d, "infantry_ticket_move", json!({"ticketId": ID, "status": "done"}), &pm()).unwrap_err();
    assert!(e.contains("3 subtask(s)") || e.contains("subtask(s) not done"), "{e}");
    assert!(e.contains("force"), "{e}");
    assert_eq!(status_of(&o), "in_progress");
    // with force: moves, and the ticket carries a log line
    tool(&d, "infantry_ticket_move", json!({"ticketId": ID, "status": "done", "force": true}), &pm()).unwrap();
    assert_eq!(status_of(&o), "done");
    let bodies: Vec<String> = block_on(o.comments(infantry_orchestrator_api::CommentQuery { ticket_id: ID.into(), which: Some("all".into()), kind: Some("note".into()), limit: None })).unwrap().into_iter().map(|c| c.body).collect();
    assert!(bodies.iter().any(|b| b.starts_with("[FORCED DONE]") && b.contains("#1 [open] BASE")), "{bodies:?}");
}

#[test]
fn rule_a_close_with_open_subtasks_needs_force() {
    let (_f, _l, d, o) = started("subtasks-close", false);
    let e = tool(&d, "infantry_ticket_close", json!({"ticketId": ID, "keepWorktree": true}), &pm()).unwrap_err();
    assert!(e.contains("NOT closed") && e.contains("force"), "{e}");
    assert_eq!(status_of(&o), "in_progress");
    tool(&d, "infantry_ticket_close", json!({"ticketId": ID, "keepWorktree": true, "force": true}), &pm()).unwrap();
    assert_eq!(status_of(&o), "done");
}

#[test]
fn rule_remove_only_open_and_only_before_start_or_by_the_pm() {
    let (f, _l, d, _o) = {
        let (f, l, d, o) = setup("subtasks-remove", StaticEnv { convert_numbered: false, ..kotlin_daemon_env() }, Duration::ZERO);
        f.env.push_ids(&[ID]);
        tool(&d, "infantry_ticket_create", json!({"title": "Steps", "projectId": "p1", "role": "backend", "subtasks": [{"title": "A"}, {"title": "B"}, {"title": "C"}]}), &pm()).unwrap();
        (f, l, d, o)
    };
    // before the ticket starts anyone who made it can remove an open subtask; the rest renumber
    let creator = Caller { session_id: Some("creator".into()), ..Default::default() };
    tool(&d, "infantry_subtask_remove", json!({"ticketId": ID, "subtaskId": "2"}), &creator).unwrap();
    let titles: Vec<(i64, String)> = list(&d).into_iter().map(|s| (s.position, s.title)).collect();
    assert_eq!(titles, vec![(1, "A".to_string()), (2, "C".to_string())]);
    tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "1", "reason": "x"}), &pm()).unwrap();
    let e = tool(&d, "infantry_subtask_remove", json!({"ticketId": ID, "subtaskId": "1"}), &pm()).unwrap_err();
    assert!(e.contains("only an open subtask is removed"), "{e}");
    tool(&d, "infantry_subtask_reopen", json!({"ticketId": ID, "subtaskId": "1"}), &pm()).unwrap();
    // started: a worker cannot remove, the PM can
    let o = infantry_board::LocalOrchestrator::with_dispatcher(d.clone(), f.bus.clone());
    start_by(&o, ID, "lead-1");
    let e = tool(&d, "infantry_subtask_remove", json!({"ticketId": ID, "subtaskId": "1"}), &worker()).unwrap_err();
    assert!(e.contains("only the PM or the owner"), "{e}");
    tool(&d, "infantry_subtask_remove", json!({"ticketId": ID, "subtaskId": "1"}), &pm()).unwrap();
    assert_eq!(list(&d).len(), 1);
}

// ---- 5. the API: MCP tool, frame, CLI shapes ------------------------------------------------------------------------

#[test]
fn api_the_mcp_tools_list_add_update_and_create_with_subtasks() {
    let (_f, _l, d, _o) = started("subtasks-api", false);
    let out = tool(&d, "infantry_subtask_list", json!({"ticketId": ID}), &worker()).unwrap();
    assert!(out.contains("#1 [open] BASE") && out.contains("#2 [open] READ") && out.contains("#3 [open] MODEL"), "{out}");
    tool(&d, "infantry_subtask_add", json!({"ticketId": ID, "title": "EXTRA", "text": "more"}), &pm()).unwrap();
    tool(&d, "infantry_subtask_update", json!({"ticketId": ID, "subtaskId": "4", "title": "EXTRA2"}), &pm()).unwrap();
    let s = &list(&d)[3];
    assert_eq!((s.title.as_str(), s.text.as_str(), s.position), ("EXTRA2", "more", 4));
    // every one of the eight tools is described
    let names = infantry_board::tools::names();
    for a in ["list", "add", "update", "done", "block", "waive", "reopen", "remove"] {
        assert!(names.contains(&format!("infantry_subtask_{a}")), "{a}");
    }
    // a blank subtask title refuses the whole create (no ticket is left behind)
    let e = tool(&d, "infantry_ticket_create", json!({"title": "Bad", "projectId": "p1", "subtasks": [{"title": " "}]}), &pm()).unwrap_err();
    assert!(e.contains("subtask"), "{e}");
}

#[test]
fn api_the_subtask_frames_answer_and_obey_the_same_rules() {
    use infantry_core::frames::{FrameCtx, FrameUnit};
    use infantry_protocol::Envelope;
    let (f, _l, d, _o) = started("subtasks-frames", false);
    let unit = infantry_board::BoardUnit::with_dispatcher(d.clone());
    assert!(unit.frames().contains(&"subtask_list") && unit.frames().contains(&"subtask_act"));
    let ctx = FrameCtx { conn_id: 1, owner: true, bus: f.bus.clone() };
    let list_frame = unit.handle(&Envelope::new("subtask_list", ID), &ctx).unwrap();
    assert!(list_frame[0].data.contains("\"BASE\"") && list_frame[0].data.contains("\"completed\":false"), "{}", list_frame[0].data);
    // a frame with no session is the owner: it may waive
    let act = json!({"ticketId": ID, "action": "waive", "subtaskId": "1", "reason": "n/a"}).to_string();
    unit.handle(&Envelope::new("subtask_act", act), &ctx).unwrap();
    assert_eq!(list(&d)[0].state, "waived");
    // a frame from a worker session cannot
    let mut e = Envelope::new("subtask_act", json!({"ticketId": ID, "action": "reopen", "subtaskId": "1"}).to_string());
    e.session_id = Some("s1".into());
    let err = unit.handle(&e, &ctx).unwrap_err().0;
    assert!(err.contains("only the PM or the owner"), "{err}");
}

// ---- 6. the numbered list ------------------------------------------------------------------------------------------

#[test]
fn numbered_lines_become_subtasks_on_create_and_start_and_the_text_stays() {
    let (f, _l, d, o) = setup("subtasks-numbered", StaticEnv { convert_numbered: true, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID, "ticket-0000000b"]);
    let desc = "Intro line\n1. BASE: first\n2. READ: second\nnot a step\n3. MODEL: third";
    // created: converted at create
    tool(&d, "infantry_ticket_create", json!({"title": "N", "projectId": "p1", "role": "backend", "description": desc}), &pm()).unwrap();
    let titles: Vec<String> = list(&d).into_iter().map(|s| s.title).collect();
    assert_eq!(titles, vec!["BASE: first", "READ: second", "MODEL: third"]);
    assert_eq!(d.board().get(ID).unwrap().description, desc, "the description text is kept");
    // idempotent: a start converts nothing more
    start_by(&o, ID, "lead-1");
    assert_eq!(list(&d).len(), 3);
    assert_eq!(d.board().convert_numbered(ID).unwrap(), 0);
    // SUBTASKS-1B changed this: a plain save (before the ticket starts) converts too, and the start converts nothing more
    save(&f.orch, &json!({"title": "Old", "projectId": "p1", "agentId": "role:backend", "description": "1. one\n2. two"}).to_string());
    assert_eq!(d.board().subtasks_of("ticket-0000000b").len(), 2, "a plain save converts (SUBTASKS-1B item 3)");
    start_by(&o, "ticket-0000000b", "lead-1");
    assert_eq!(d.board().subtasks_of("ticket-0000000b").len(), 2, "a start adds no duplicate");
}

#[test]
fn the_one_time_migration_converts_tickets_not_done_and_never_touches_done_ones() {
    let (f, _l, d, _o) = setup("subtasks-migrate-numbered", StaticEnv { convert_numbered: false, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&["ticket-0000000a", "ticket-0000000b", "ticket-0000000c"]);
    save(&f.orch, r#"{"title":"Todo","projectId":"p1","description":"1. a\n2. b"}"#);
    save(&f.orch, r#"{"title":"Done","projectId":"p1","description":"1. x\n2. y"}"#);
    save(&f.orch, r#"{"title":"Plain","projectId":"p1","description":"no list"}"#);
    mv(&f.orch, r#"{"id":"ticket-0000000b","status":"done"}"#);
    let board = d.board();
    assert_eq!(board.migrate_numbered_once().unwrap(), 2);
    assert_eq!(board.subtasks_of("ticket-0000000a").len(), 2);
    assert!(board.subtasks_of("ticket-0000000b").is_empty(), "a done ticket is not touched");
    assert!(board.subtasks_of("ticket-0000000c").is_empty());
    // once only: marked, and idempotent even when called through the plain conversion
    assert_eq!(board.migrate_numbered_once().unwrap(), 0);
    assert_eq!(board.convert_all_numbered().unwrap(), 0);
    assert_eq!(board.subtasks_of("ticket-0000000a").len(), 2);
}

#[test]
fn a_ticket_without_subtasks_keeps_the_numbered_list_fallback() {
    let (_f, _l, d, _o) = started_numbered_off();
    let err = d.complete(ID, "1: base ok.", worker_author(), true).err().expect("refused").to_string();
    assert!(err.contains("numbered list") && err.contains('2'), "{err}");
}

fn started_numbered_off() -> (Fixture, Arc<FakeLauncher>, Arc<Dispatcher>, infantry_board::LocalOrchestrator) {
    let (f, l, d, o) = setup("subtasks-fallback", StaticEnv { lead_mail: true, convert_numbered: false, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID]);
    save(&f.orch, &json!({"title": "Plain", "projectId": "p1", "agentId": "role:backend", "description": "1. a\n2. b"}).to_string());
    start_by(&o, ID, "lead-1");
    (f, l, d, o)
}

// ---- 7. the brief and the false-failure rule ----------------------------------------------------------------------

#[test]
fn the_brief_lists_the_subtasks_with_ids_and_the_command_to_mark_each_done() {
    let (_f, l, d, _o) = started("subtasks-brief", false);
    let brief = l.briefs.lock().unwrap()[0].1.clone();
    let ids: Vec<String> = list(&d).into_iter().map(|s| s.id).collect();
    assert!(brief.contains("SUBTASKS of this ticket"), "{brief}");
    assert!(brief.contains(&format!("1. [open] BASE (id {})", &ids[0])), "{brief}");
    assert!(brief.contains("2. [open] READ") && brief.contains("   read the files") && brief.contains("3. [open] MODEL"), "{brief}");
    assert!(brief.contains(&format!("infantry ticket subtask done {ID} <n|id> --proof")), "{brief}");
    assert!(brief.contains("infantry_subtask_done"), "{brief}");
    assert!(brief.contains("infantry ticket subtask block"), "{brief}");
    assert!(brief.contains("The ticket closes itself when the last subtask is done"), "{brief}");
    assert!(brief.contains("If you cannot finish a subtask, block it with the reason (it posts a kind issue comment) and stop"), "{brief}");
    assert!(!brief.contains("If any item of the ticket is not finished or not proven"), "the plain finish line is replaced");
    // a ticket without subtasks keeps the plain finish line
    let (_f2, l2, _d2, _o2) = started_numbered_off();
    assert!(l2.briefs.lock().unwrap()[0].1.contains("If any item of the ticket is not finished or not proven"));
}

#[test]
fn a_blocked_subtask_is_an_issue_so_a_clean_end_is_a_question_not_a_failure() {
    let (f, _l, d, o) = started("subtasks-blocked", false);
    tool(&d, "infantry_subtask_block", json!({"ticketId": ID, "subtaskId": "2", "reason": "which base branch?"}), &worker()).unwrap();
    let issues = block_on(o.comments(infantry_orchestrator_api::CommentQuery { ticket_id: ID.into(), which: Some("all".into()), kind: Some("issue".into()), limit: None })).unwrap();
    assert!(issues.iter().any(|c| c.body.contains("[SUBTASK BLOCKED] #2 READ: which base branch?") && c.author.session_id.as_deref() == Some("s1")), "{issues:?}");
    // the worker ends clean with a done comment on top of it: the ticket stays, and nothing is reported as a failure
    block_on(o.comment_add(CommentAdd { ticket_id: ID.into(), body: "commit x".into(), kind: Some("done".into()), state: None, author: worker_author(), wake_kind: None, wake_key: None })).unwrap();
    block_on(o.on_done(infantry_orchestrator_api::DoneReport { ticket_id: ID.into(), session_id: "s1".into(), outcome: "SUCCEEDED".into(), detail: None, background_running: 0 })).unwrap();
    assert_eq!(status_of(&o), "in_progress", "a done comment does not close a ticket with open subtasks");
    let t = ticket_notes(&o, ID);
    assert!(!t.iter().any(|b| b.contains("AUTOMATIC FAILURE")), "{t:?}");
    assert!(f.env.failed.lock().unwrap().is_empty(), "{:?}", f.env.failed.lock().unwrap());
    assert!(notes(&f).iter().any(|n| n.contains("waiting for your answer")), "{:?}", notes(&f));
}

// ---- 8. events ---------------------------------------------------------------------------------------------------

#[test]
fn every_subtask_change_emits_subtask_changed() {
    let (f, _l, d, _o) = started("subtasks-events", false);
    let mut rx = f.bus.subscribe_events();
    assert_eq!(infantry_board::subtasks::EVENT, "subtask.changed");
    assert_eq!(infantry_orchestrator_api::hooks::SUBTASK_CHANGED, "subtask.changed");
    done(&d, &worker(), "1", "commit a").unwrap();
    tool(&d, "infantry_subtask_block", json!({"ticketId": ID, "subtaskId": "2", "reason": "r"}), &worker()).unwrap();
    tool(&d, "infantry_subtask_waive", json!({"ticketId": ID, "subtaskId": "3", "reason": "r"}), &pm()).unwrap();
    let mut seen: Vec<(String, String, String)> = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if ev.name == "subtask.changed" {
            assert_eq!(ev.payload["ticketId"], ID);
            seen.push((ev.payload["action"].as_str().unwrap().into(), ev.payload["state"].as_str().unwrap().into(), ev.payload["subtaskId"].as_str().unwrap().into()));
        }
    }
    let ids: Vec<String> = list(&d).into_iter().map(|s| s.id).collect();
    assert_eq!(
        seen,
        vec![("done".to_string(), "done".to_string(), ids[0].clone()), ("block".to_string(), "blocked".to_string(), ids[1].clone()), ("waive".to_string(), "waived".to_string(), ids[2].clone())]
    );
}

#[test]
fn the_subtask_actor_shape_is_generic() {
    // the board API itself (no tool): an owner actor can do everything; no product or provider name is involved
    let (_f, _l, d, _o) = started("subtasks-generic", false);
    let all = d.board().subtask_act(&SubtaskActor::owner(), &SubtaskAct { ticket_id: ID.into(), action: "list".into(), ..Default::default() }).unwrap();
    assert_eq!(all.len(), 3);
}


#[test]
fn api_the_ticket_save_frame_creates_the_subtasks_with_the_ticket_and_refuses_them_on_an_edit() {
    use infantry_core::frames::{FrameCtx, FrameUnit};
    use infantry_protocol::Envelope;
    let (f, _l, d, _o) = setup("subtasks-save-frame", StaticEnv { convert_numbered: false, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID]);
    let unit = infantry_board::BoardUnit::with_dispatcher(d.clone());
    let ctx = FrameCtx { conn_id: 1, owner: true, bus: f.bus.clone() };
    let body = json!({"title": "Framed", "projectId": "p1", "subtasks": [{"title": "one"}, {"title": "two", "text": "t"}]}).to_string();
    unit.handle(&Envelope::new("ticket_save", body), &ctx).unwrap();
    let titles: Vec<String> = list(&d).into_iter().map(|s| s.title).collect();
    assert_eq!(titles, vec!["one", "two"]);
    let edit = json!({"id": ID, "title": "Framed 2", "subtasks": [{"title": "x"}]}).to_string();
    let err = unit.handle(&Envelope::new("ticket_save", edit), &ctx).unwrap_err().0;
    assert!(err.contains("subtasks are given on a create"), "{err}");
}

// ---- SUBTASKS-1B (tests written red first) ------------------------------------------------------------------------

/// 2. BULK ADD: one `infantry_subtask_add_many` call, one transaction, one `subtask.changed` event per added subtask.
#[test]
fn bulk_add_many_adds_all_in_one_call_one_event_each_and_is_all_or_nothing() {
    let (f, _l, d, _o) = started("subtasks-addmany", false);
    let mut rx = f.bus.subscribe_events();
    let out = tool(&d, "infantry_subtask_add_many", json!({"ticketId": ID, "titles": ["EXTRA A", "EXTRA B :: with text", {"title": "EXTRA C"}]}), &pm()).unwrap();
    assert!(out.contains("#4 [open] EXTRA A") && out.contains("#6 [open] EXTRA C"), "{out}");
    let all = list(&d);
    assert_eq!(all.len(), 6);
    assert_eq!((all[4].title.as_str(), all[4].text.as_str(), all[4].position), ("EXTRA B", "with text", 5));
    // one subtask.changed per added subtask, action add, in order
    let mut seen = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if ev.name == "subtask.changed" {
            seen.push((ev.payload["action"].as_str().unwrap().to_string(), ev.payload["title"].as_str().unwrap().to_string()));
        }
    }
    assert_eq!(seen, vec![("add".to_string(), "EXTRA A".to_string()), ("add".to_string(), "EXTRA B".to_string()), ("add".to_string(), "EXTRA C".to_string())]);
    // all or nothing: one blank title refuses the whole batch and adds none
    let e = tool(&d, "infantry_subtask_add_many", json!({"ticketId": ID, "titles": ["GOOD", " "]}), &pm()).unwrap_err();
    assert!(e.contains("subtask"), "{e}");
    assert_eq!(list(&d).len(), 6, "nothing added");
    // an empty list is refused
    assert!(tool(&d, "infantry_subtask_add_many", json!({"ticketId": ID, "titles": []}), &pm()).is_err());
    // the add rules hold: a worker does not add steps to a running ticket
    let e = tool(&d, "infantry_subtask_add_many", json!({"ticketId": ID, "titles": ["W"]}), &worker()).unwrap_err();
    assert!(e.contains("only the PM or the owner"), "{e}");
    // described like the other tools
    assert!(infantry_board::tools::names().contains(&"infantry_subtask_add_many".to_string()));
}

#[test]
fn bulk_add_many_frame_obeys_the_same_rules() {
    use infantry_core::frames::{FrameCtx, FrameUnit};
    use infantry_protocol::Envelope;
    let (f, _l, d, _o) = started("subtasks-addmany-frame", false);
    let unit = infantry_board::BoardUnit::with_dispatcher(d.clone());
    let ctx = FrameCtx { conn_id: 1, owner: true, bus: f.bus.clone() };
    let act = json!({"ticketId": ID, "action": "add_many", "items": [{"title": "F1"}, {"title": "F2", "text": "t"}]}).to_string();
    let out = unit.handle(&Envelope::new("subtask_act", act.clone()), &ctx).unwrap();
    assert!(out[0].data.contains("\"F1\"") && out[0].data.contains("\"F2\""), "{}", out[0].data);
    assert_eq!(list(&d).len(), 5);
    let mut e = Envelope::new("subtask_act", act);
    e.session_id = Some("s1".into());
    let err = unit.handle(&e, &ctx).unwrap_err().0;
    assert!(err.contains("only the PM or the owner"), "{err}");
    assert_eq!(list(&d).len(), 5);
}

fn short_code_board(tag: &str) -> (Fixture, Arc<FakeLauncher>, Arc<Dispatcher>, infantry_board::LocalOrchestrator) {
    let (f, l, d, o) = setup(tag, StaticEnv { lead_mail: true, convert_numbered: true, ..kotlin_daemon_env() }, Duration::ZERO);
    f.env.push_ids(&[ID, "ticket-0000000b"]);
    (f, l, d, o)
}

fn titles(d: &Dispatcher) -> Vec<String> {
    list(d).into_iter().map(|s| s.title).collect()
}

/// 3. SHORT CODE, one test per syntax.
#[test]
fn short_code_checkbox_lines_become_subtasks_on_create() {
    let (_f, _l, d, _o) = short_code_board("subtasks-sc-box");
    let desc = "Intro\n- [ ] first step\n* [ ] second step\n  - [ ] indented third\nnot a step - [ ] mid line";
    tool(&d, "infantry_ticket_create", json!({"title": "Box", "projectId": "p1", "description": desc}), &pm()).unwrap();
    assert_eq!(titles(&d), vec!["first step", "second step", "indented third"]);
    assert!(list(&d).iter().all(|s| s.state == "open"));
    assert_eq!(d.board().get(ID).unwrap().description, desc, "the converted lines stay in the text");
}

#[test]
fn short_code_sub_line_is_a_semicolon_list() {
    let (_f, _l, d, _o) = short_code_board("subtasks-sc-sub");
    tool(&d, "infantry_ticket_create", json!({"title": "Sub", "projectId": "p1", "description": "Do it\n/sub write test; fix code ;  ;run guards\n"}), &pm()).unwrap();
    assert_eq!(titles(&d), vec!["write test", "fix code", "run guards"]);
}

#[test]
fn short_code_numbered_lines_still_work_and_mix_in_line_order() {
    let (_f, _l, d, _o) = short_code_board("subtasks-sc-mix");
    tool(&d, "infantry_ticket_create", json!({"title": "Mix", "projectId": "p1", "description": "1. one\n- [ ] two\n/sub three; four\n2. five"}), &pm()).unwrap();
    assert_eq!(titles(&d), vec!["one", "two", "three", "four", "five"]);
}

#[test]
fn short_code_ticked_lines_are_done_with_a_proof_only_before_the_ticket_starts() {
    let (f, _l, d, o) = short_code_board("subtasks-sc-ticked");
    tool(&d, "infantry_ticket_create", json!({"title": "Ticked", "projectId": "p1", "role": "backend", "description": "- [x] already done\n- [X] also done\n- [ ] to do"}), &pm()).unwrap();
    let all = list(&d);
    assert_eq!(titles(&d), vec!["already done", "also done", "to do"]);
    assert_eq!(all[0].state, "done");
    assert!(all[0].proof.as_deref().unwrap_or("").starts_with("ticked in the description by "), "{:?}", all[0].proof);
    assert_eq!(all[1].state, "done");
    assert_eq!(all[2].state, "open");
    // once the ticket has started, a saved description no longer adds steps (a ticked line is never trusted then)
    start_by(&o, ID, "lead-1");
    save(&f.orch, &json!({"id": ID, "description": "- [x] already done\n- [x] sneaked in\n- [ ] late"}).to_string());
    assert_eq!(list(&d).len(), 3, "a started ticket's steps change only through the subtask tools");
}

/// 3. IDEMPOTENCY: save twice = the same subtasks; a changed description adds only what is new, never a duplicate title.
#[test]
fn short_code_is_idempotent_on_save_and_never_duplicates_a_title() {
    let (f, _l, d, _o) = short_code_board("subtasks-sc-idem");
    let desc = "- [ ] alpha\n/sub beta; gamma";
    save(&f.orch, &json!({"title": "Idem", "projectId": "p1", "description": desc}).to_string());
    assert_eq!(titles(&d), vec!["alpha", "beta", "gamma"], "a plain save converts too (before the ticket starts)");
    let first: Vec<String> = list(&d).into_iter().map(|s| s.id).collect();
    save(&f.orch, &json!({"id": ID, "description": desc}).to_string());
    save(&f.orch, &json!({"id": ID, "description": desc}).to_string());
    assert_eq!(list(&d).into_iter().map(|s| s.id).collect::<Vec<_>>(), first, "saving the same text again changes nothing");
    // the same title in another syntax, any case: still one subtask
    save(&f.orch, &json!({"id": ID, "description": format!("{desc}\n1. ALPHA\n- [ ] delta")}).to_string());
    assert_eq!(titles(&d), vec!["alpha", "beta", "gamma", "delta"]);
    // a title the PM added by hand is not duplicated by a line of the same title
    tool(&d, "infantry_subtask_add", json!({"ticketId": ID, "title": "epsilon"}), &pm()).unwrap();
    save(&f.orch, &json!({"id": ID, "description": format!("{desc}\n- [ ] epsilon")}).to_string());
    assert_eq!(titles(&d).iter().filter(|t| *t == "epsilon").count(), 1);
}

#[test]
fn short_code_is_skipped_when_the_create_gives_its_own_subtasks() {
    let (_f, _l, d, _o) = short_code_board("subtasks-sc-explicit");
    tool(&d, "infantry_ticket_create", json!({"title": "Own", "projectId": "p1", "description": "- [ ] from text", "subtasks": [{"title": "given"}]}), &pm()).unwrap();
    assert_eq!(titles(&d), vec!["given"]);
}

/// 4. THE HOLE: a raw ticket_move / ticket_close frame with force from a session is refused; the owner (no session) may.
#[test]
fn frame_force_is_refused_from_any_session_and_honored_for_the_owner() {
    use infantry_core::frames::{FrameCtx, FrameUnit};
    use infantry_protocol::Envelope;
    let (f, _l, d, o) = started("subtasks-hole", false);
    let unit = infantry_board::BoardUnit::with_dispatcher(d.clone());
    let ctx = FrameCtx { conn_id: 1, owner: true, bus: f.bus.clone() };
    let mv = json!({"id": ID, "status": "done", "force": true}).to_string();
    let close = json!({"ticketId": ID, "keepWorktree": true, "force": true}).to_string();
    // a session that is not the ticket's worker (the lead / a PM): refused, both frames
    for who in ["pm-1", "lead-1", "s9"] {
        let mut e = Envelope::new("ticket_move", mv.clone());
        e.session_id = Some(who.into());
        let err = unit.handle(&e, &ctx).unwrap_err().0;
        assert!(err.contains("force") && err.contains("session"), "{who}: {err}");
        let mut e = Envelope::new("ticket_close", close.clone());
        e.session_id = Some(who.into());
        let err = unit.handle(&e, &ctx).unwrap_err().0;
        assert!(err.contains("force") && err.contains("session"), "{who}: {err}");
    }
    // the ticket's own worker too
    let mut e = Envelope::new("ticket_move", mv.clone());
    e.session_id = Some("s1".into());
    assert!(unit.handle(&e, &ctx).is_err());
    assert_eq!(status_of(&o), "in_progress", "nothing moved");
    // a session frame WITHOUT force still gets the ordinary subtask refusal
    let mut e = Envelope::new("ticket_move", json!({"id": ID, "status": "done"}).to_string());
    e.session_id = Some("pm-1".into());
    let err = unit.handle(&e, &ctx).unwrap_err().0;
    assert!(err.contains("subtask(s) not done"), "{err}");
    // the owner (no session on the frame) may force
    unit.handle(&Envelope::new("ticket_move", mv), &ctx).unwrap();
    assert_eq!(status_of(&o), "done");
}

// ---- SUBTASKS-4: a change by a tool is pushed live ------------------------------------------------------------------

fn pushed(rx: &mut tokio::sync::broadcast::Receiver<infantry_protocol::Envelope>) -> Vec<infantry_protocol::Envelope> {
    let mut v = Vec::new();
    while let Ok(e) = rx.try_recv() {
        v.push(e);
    }
    v
}

#[test]
fn live_a_tool_change_pushes_one_subtasks_frame_to_every_client() {
    let (f, _l, d, _o) = started("subtasks-live-tool", false);
    let mut a = f.bus.subscribe();
    let mut b = f.bus.subscribe();
    done(&d, &worker(), "1", "ran it").unwrap();
    for rx in [&mut a, &mut b] {
        let frames: Vec<_> = pushed(rx).into_iter().filter(|e| e.r#type == "subtasks").collect();
        assert_eq!(frames.len(), 1, "one subtasks frame per change");
        let v: Value = serde_json::from_str(&frames[0].data).unwrap();
        assert_eq!(v["ticketId"], ID);
        assert_eq!(v["completed"], false);
        assert_eq!(v["subtasks"][0]["state"], "done");
        assert_eq!(v["subtasks"].as_array().unwrap().len(), 3);
    }
}

#[test]
fn live_add_many_is_one_push_and_a_list_pushes_nothing() {
    let (f, _l, d, _o) = started("subtasks-live-many", false);
    let mut rx = f.bus.subscribe();
    tool(&d, "infantry_subtask_add_many", json!({"ticketId": ID, "titles": ["A", "B"]}), &pm()).unwrap();
    let frames: Vec<_> = pushed(&mut rx).into_iter().filter(|e| e.r#type == "subtasks").collect();
    assert_eq!(frames.len(), 1, "add_many is batched into one frame");
    assert_eq!(serde_json::from_str::<Value>(&frames[0].data).unwrap()["subtasks"].as_array().unwrap().len(), 5);
    tool(&d, "infantry_subtask_list", json!({"ticketId": ID}), &pm()).unwrap();
    assert!(pushed(&mut rx).iter().all(|e| e.r#type != "subtasks"), "a list changes nothing");
}

#[test]
fn live_the_closing_tick_pushes_subtasks_completed_and_the_done_ticket() {
    let (f, _l, d, _o) = started("subtasks-live-close", false);
    done(&d, &worker(), "1", "p1").unwrap();
    done(&d, &worker(), "2", "p2").unwrap();
    let mut rx = f.bus.subscribe();
    done(&d, &worker(), "3", "p3").unwrap();
    let frames = pushed(&mut rx);
    let last = frames.iter().rev().find(|e| e.r#type == "subtasks").expect("a subtasks frame");
    assert_eq!(serde_json::from_str::<Value>(&last.data).unwrap()["completed"], true);
    let t = frames.iter().rev().find(|e| e.r#type == "ticket").expect("the ticket frame after the move to done");
    assert!(t.data.contains("\"status\":\"done\""), "{}", t.data);
    let n_sub = frames.iter().filter(|e| e.r#type == "subtasks").count();
    assert_eq!(n_sub, 1);
}

#[test]
fn live_a_frame_act_is_pushed_once_not_twice() {
    use infantry_core::frames::{FrameCtx, FrameUnit};
    use infantry_protocol::Envelope;
    let (f, _l, d, _o) = started("subtasks-live-frame", false);
    let unit = infantry_board::BoardUnit::with_dispatcher(d.clone());
    let ctx = FrameCtx { conn_id: 1, owner: true, bus: f.bus.clone() };
    let mut rx = f.bus.subscribe();
    let act = json!({"ticketId": ID, "action": "waive", "subtaskId": "1", "reason": "n/a"}).to_string();
    unit.handle(&Envelope::new("subtask_act", act), &ctx).unwrap();
    assert_eq!(pushed(&mut rx).iter().filter(|e| e.r#type == "subtasks").count(), 1);
}
