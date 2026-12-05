// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! PLAN-MODE-1: a session in plan mode reads and answers only.
//!
//! - the daemon gate: a mutating tool call is refused in plan mode ("plan mode: ask the owner to approve") and allowed in
//!   normal mode; a read-only tool always runs; `session_mode` switches it and the gate follows at once;
//! - only the owner switches the mode (an agent's own connection is refused);
//! - the harness: a plan session launches with [`ApprovalMode::Plan`] and each turn opens with the plan note; after a
//!   switch the next turn relaunches the process in the new mode (resuming), with no restart by hand.
//!
//! A composed daemon on a scratch state dir and a free loopback port.
use infantry_conformance::client::Client;
use infantry_daemon::auth::AccessPolicy;
use infantry_daemon::harness::{Capabilities, EventSink, Harness, HarnessEvent, HarnessSession, OpenRequest, RunStart, Turn, TurnEnd};
use infantry_daemon::server::{self, App};
use infantry_daemon::sessions::{Config, Daemon, NewOpts};
use infantry_harness::{ApprovalMode, PLAN_NOTE, PLAN_REFUSAL};
use infantry_protocol::session::SessionState;
use infantry_protocol::Envelope;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const T: Duration = Duration::from_secs(10);

/// What the recorder saw: each open's approval mode, and each turn's prompt.
#[derive(Default)]
struct Seen {
    opens: Vec<ApprovalMode>,
    prompts: Vec<String>,
}

/// A harness that records its opens and turns and ends each turn at once.
#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Seen>>);

struct RecSession {
    seen: Arc<Mutex<Seen>>,
    sink: EventSink,
}

impl Harness for Recorder {
    fn name(&self) -> &str {
        "recorder"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    fn open(&self, req: OpenRequest, sink: EventSink) -> Result<Box<dyn HarnessSession>, String> {
        self.0.lock().unwrap().opens.push(req.approval);
        Ok(Box::new(RecSession { seen: self.0.clone(), sink }))
    }
}

impl HarnessSession for RecSession {
    fn send_turn(&mut self, turn: Turn) -> Result<RunStart, String> {
        self.seen.lock().unwrap().prompts.push(turn.prompt);
        let sink = self.sink.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            sink.emit(HarnessEvent::Text("ok".into()));
            sink.emit(HarnessEvent::TurnEnded { end: TurnEnd::Completed, exit_code: None, reason: None, process_alive: true });
        });
        Ok(RunStart { pid: Some(4242), provider_session_id: Some("rec-1".into()) })
    }
    fn interrupt(&mut self) -> bool {
        false
    }
    fn close(&mut self, _force: bool) {}
    fn process_alive(&self) -> bool {
        true
    }
}

fn wait(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + T;
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_mode_refuses_changes_until_the_owner_switches_it_back() {
    let dir = std::env::temp_dir().join(format!("infantry-plan-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let rec = Recorder::default();
    let seen = rec.0.clone();
    let daemon = Daemon::new(Arc::new(rec), Config::new(dir.clone(), dir.clone())).unwrap();
    let _c = infantry_daemon::compose::build(&daemon, &dir).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let d = daemon.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let policy = Arc::new(AccessPolicy::new("127.0.0.1", None).unwrap());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            server::serve(listener, App { daemon: d, policy }, std::future::pending()).await.unwrap();
        });
    });
    let port = rx.recv_timeout(T).unwrap();
    let mut ws = Client::connect(&format!("ws://127.0.0.1:{port}"), None).unwrap();
    ws.wait_for(T, |e| e.r#type == "ready").unwrap();

    // A plan session (started with its first turn) and a normal one.
    let plan = daemon.launch(NewOpts { mode: Some("plan".into()), prompt: Some("what does main do?".into()), ..Default::default() }).unwrap();
    let normal = daemon.launch(NewOpts { ..Default::default() }).unwrap();
    assert!(daemon.record(&plan).unwrap().plan_mode, "the plan session is stored in plan mode");
    assert!(!daemon.record(&normal).unwrap().plan_mode);
    let bad = daemon.launch(NewOpts { mode: Some("yolo".into()), ..Default::default() });
    assert!(bad.unwrap_err().contains("unknown mode"), "an unknown mode is refused");

    // The harness: plan approval, and the turn opens with the note (the transcript keeps the typed text).
    wait("the plan session's first turn", || seen.lock().unwrap().prompts.len() == 1);
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.opens, vec![ApprovalMode::Plan], "a plan session launches in the harness's plan mode");
        assert!(s.prompts[0].starts_with(PLAN_NOTE) && s.prompts[0].ends_with("what does main do?"), "{}", s.prompts[0]);
    }

    let mut n = 0;
    let mut req = |ty: &str, data: Value| -> (String, Value) {
        n += 1;
        let rid = format!("r{n}");
        let mut e = Envelope::new(ty, data.to_string());
        e.request_id = Some(rid.clone());
        ws.send(&e).unwrap();
        let r = ws.wait_for(T, |r| r.request_id.as_deref() == Some(rid.as_str())).unwrap();
        (r.r#type.clone(), serde_json::from_str(&r.data).unwrap_or(Value::String(r.data)))
    };
    let refused = |v: &Value| v["isError"] == json!(true) && v["text"].as_str().unwrap_or("").contains(PLAN_REFUSAL);
    let create = |sid: &str| json!({"name": "infantry_ticket_create", "arguments": {"title": "plan-mode probe"}, "client": {"sessionId": sid}});
    let read = |sid: &str| json!({"name": "infantry_list_sessions", "arguments": {}, "client": {"sessionId": sid}});

    // Plan: a mutating tool is refused with the plain text; a read-only one runs.
    let (_, r) = req("plugin_tool_call", create(&plan));
    assert!(refused(&r), "a mutating call in plan mode: {r}");
    assert_eq!(r["text"], json!(format!("infantry_ticket_create refused: {PLAN_REFUSAL}")));
    // The owner sees it in the session's chat as well.
    let tail = daemon.transcript_tail(&plan, 50).map(|(items, _)| Value::Array(items).to_string()).unwrap_or_default();
    assert!(tail.contains(&format!("infantry_ticket_create refused: {PLAN_REFUSAL}")), "the refusal is in the transcript: {tail}");
    let (_, r) = req("plugin_tool_call", read(&plan));
    assert!(!refused(&r), "a read-only call in plan mode: {r}");
    // Normal: the same mutating call is not refused by the plan gate.
    let (_, r) = req("plugin_tool_call", create(&normal));
    assert!(!refused(&r), "a mutating call in normal mode: {r}");

    // The owner switches the plan session to normal: the gate follows at once.
    let (ty, r) = req("session_mode", json!({"sessionId": plan, "mode": "normal"}));
    assert_eq!(ty, "session_mode", "{r}");
    assert_eq!((r["mode"].clone(), r["changed"].clone()), (json!("normal"), json!(true)));
    assert!(!daemon.record(&plan).unwrap().plan_mode);
    let (_, r) = req("plugin_tool_call", create(&plan));
    assert!(!refused(&r), "after the switch to normal: {r}");
    // And the normal one into plan.
    let (_, r) = req("session_mode", json!({"sessionId": normal, "mode": "plan"}));
    assert_eq!(r["planMode"], json!(true));
    let (_, r) = req("plugin_tool_call", create(&normal));
    assert!(refused(&r), "after the switch to plan: {r}");
    let (ty, r) = req("session_mode", json!({"sessionId": normal, "mode": "maybe"}));
    assert_eq!(ty, "error", "{r}");

    // The next turn follows the new mode: the process launched in plan goes, a normal one resumes the conversation.
    wait("the first turn's end", || daemon.record(&plan).unwrap().state != SessionState::Busy);
    std::thread::sleep(Duration::from_millis(100));
    daemon.deliver(&plan, "go ahead").unwrap();
    wait("the second turn", || seen.lock().unwrap().prompts.len() == 2);
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.opens.len(), 2, "the switch relaunched the process for the next turn");
        assert_ne!(s.opens[1], ApprovalMode::Plan, "the relaunch is in normal mode");
        assert!(!s.prompts[1].contains(PLAN_NOTE), "no plan note in normal mode: {}", s.prompts[1]);
    }

    // Only the owner switches the mode: an agent connection (its session token) is refused.
    let token = daemon.tunnel.mint(&normal);
    let mut agent = Client::connect(&format!("ws://127.0.0.1:{port}"), Some(&token)).unwrap();
    agent.wait_for(T, |e| e.r#type == "ready").unwrap();
    let mut e = Envelope::new("session_mode", json!({"sessionId": normal, "mode": "normal"}).to_string());
    e.request_id = Some("agent-1".into());
    agent.send(&e).unwrap();
    let r = agent.wait_for(T, |r| r.request_id.as_deref() == Some("agent-1")).unwrap();
    assert_eq!(r.r#type, "error");
    assert!(r.data.contains("only the owner switches plan mode"), "{}", r.data);
    assert!(daemon.record(&normal).unwrap().plan_mode, "the agent could not lift its own plan mode");
    let _ = std::fs::remove_dir_all(&dir);
}
