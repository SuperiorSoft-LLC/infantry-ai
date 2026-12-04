// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! MSG-DROP-1: send-to-visible latency of a session's chat replies on the daemon side, measured on a real WS server with
//! the stub harness. A driver connection prompts; a second connection stands for the app and records when each frame
//! reaches it. Three paths:
//! 1. a live turn's frames pushed to the app: the push itself adds no measurable wait;
//! 2. a message the owner sends while the agent is mid-turn (`queue_add`, what the composer does for a running
//!    session): it waits for the rest of the current turn, so the reply is as late as the agent's turn is long;
//! 3. a push while the app's own connection runs a slow unit frame: held at most `Config::frame_detach_ms`.
//! The timings print as a table (`cargo test ... push_latency -- --nocapture`).
use infantry_conformance::client::Client;
use infantry_daemon::auth::AccessPolicy;
use infantry_daemon::harness::stub::Stub;
use infantry_daemon::server::{self, App};
use infantry_daemon::sessions::{Config, Daemon, FrameUnits, FRAME_DETACH_MS};
use infantry_protocol::Envelope;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const TURN_START_MS: u64 = 1_200;
const SLOW_MS: u64 = 1_500;

struct Units;

impl FrameUnits for Units {
    fn owns(&self, ty: &str) -> bool {
        ty == "slow_probe"
    }
    fn handle(&self, _env: Envelope, _owner: bool) -> Vec<String> {
        std::thread::sleep(Duration::from_millis(SLOW_MS));
        vec![serde_json::to_string(&Envelope::new("slow_done", "ok")).unwrap()]
    }
    fn hello(&self) -> Vec<String> {
        Vec::new()
    }
    fn http(&self) -> Option<axum::Router> {
        None
    }
}

fn start() -> u16 {
    let dir = std::env::temp_dir().join(format!("infantry-daemon-push-latency-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let daemon = Daemon::new(Arc::new(Stub { start_ms: TURN_START_MS, line_ms: 25 }), Config::new(dir.clone(), dir)).unwrap();
            daemon.set_units(Arc::new(Units));
            let policy = Arc::new(AccessPolicy::new("127.0.0.1", None).unwrap());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            server::serve(listener, App { daemon, policy }, std::future::pending()).await.unwrap();
        });
    });
    rx.recv_timeout(Duration::from_secs(10)).unwrap()
}

type Log = Vec<(u128, Envelope)>;

fn first(log: &Log, pred: impl Fn(&Envelope) -> bool) -> u128 {
    log.iter().find(|(_, e)| pred(e)).map(|(t, _)| *t).unwrap_or_else(|| panic!("frame not seen"))
}

fn nth(log: &Log, n: usize, pred: impl Fn(&Envelope) -> bool) -> u128 {
    log.iter().filter(|(_, e)| pred(e)).nth(n).map(|(t, _)| *t).unwrap_or_else(|| panic!("frame {n} not seen"))
}

fn finished(e: &Envelope) -> bool {
    e.r#type == "finished"
}

#[test]
fn chat_reply_latency_by_path() {
    let port = start();
    let url = format!("ws://127.0.0.1:{port}");
    let t = Duration::from_secs(30);
    let mut a = Client::connect(&url, None).unwrap();
    let mut app = Client::connect(&url, None).unwrap();
    a.wait_for(t, |e| e.r#type == "ready").unwrap();
    app.wait_for(t, |e| e.r#type == "ready").unwrap();
    let t0 = Instant::now();
    let (go_tx, go_rx) = mpsc::channel::<()>();

    // The app: records every frame; after the second turn ends it starts a slow frame on its own connection, then lets
    // the driver start the third turn.
    let viewer = std::thread::spawn(move || {
        let mut log: Log = Vec::new();
        let mut done = 0;
        while done < 3 {
            let Some(e) = app.next(t).unwrap() else { panic!("the app saw no frame for {t:?}") };
            let fin = finished(&e);
            log.push((t0.elapsed().as_millis(), e));
            if fin {
                done += 1;
                if done == 2 {
                    app.send_frame("slow_probe", "", None).unwrap();
                    go_tx.send(()).unwrap();
                }
            }
        }
        app.close();
        log
    });

    let mut log_a: Log = Vec::new();
    let mut read_a = |a: &mut Client, log: &mut Log, until: &dyn Fn(&Envelope) -> bool| loop {
        let e = a.next(t).unwrap().expect("driver frame");
        let stop = until(&e);
        log.push((t0.elapsed().as_millis(), e));
        if stop {
            break;
        }
    };
    a.send_frame("prompt", "first", None).unwrap();
    read_a(&mut a, &mut log_a, &|e| e.r#type == "session");
    let sid = log_a.last().unwrap().1.session_id.clone().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let queued_at = t0.elapsed().as_millis();
    let mut q = Envelope::new("queue_add", "second");
    q.session_id = Some(sid.clone());
    a.send(&q).unwrap();
    read_a(&mut a, &mut log_a, &|e| e.r#type == "finished");
    read_a(&mut a, &mut log_a, &|e| e.r#type == "finished");
    go_rx.recv_timeout(t).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let mut p = Envelope::new("prompt", "third");
    p.session_id = Some(sid);
    a.send(&p).unwrap();
    read_a(&mut a, &mut log_a, &|e| e.r#type == "finished");
    a.close();
    let log_app = viewer.join().unwrap();

    let out = |e: &Envelope| e.r#type == "stdout";
    // 1. live push: the first output of turn 1 on the app vs on the driver's own connection.
    let push = nth(&log_app, 0, out) as i128 - nth(&log_a, 0, out) as i128;
    // 2. queued behind a running turn: from queue_add to the app seeing its turn start, and turn 1's end.
    let second_turn = first(&log_app, |e| e.r#type == "turn" && e.data == "second");
    let first_end = nth(&log_app, 0, finished);
    // 3. a push while the app's connection runs a slow frame: turn 3's start on the app vs on the driver.
    let third_app = first(&log_app, |e| e.r#type == "turn" && e.data == "third");
    let third_a = first(&log_a, |e| e.r#type == "turn" && e.data == "third");
    let held = third_app as i128 - third_a as i128;
    eprintln!("MSG-DROP-1 send-to-visible (stub turn start {TURN_START_MS} ms, frame_detach_ms {FRAME_DETACH_MS}):");
    eprintln!("  1. live push to the app (app minus driver):           {push} ms");
    eprintln!("  2. owner message queued mid-turn -> its turn starts:  {} ms (turn 1 ended at +{} ms after the queue_add)", second_turn - queued_at, first_end - queued_at);
    eprintln!("  3. push while the app runs a slow frame:              {held} ms (slow frame {SLOW_MS} ms)");

    assert!(push.abs() < 100, "the push to a second connection added {push} ms");
    assert!(second_turn >= first_end, "the queued message ran before the running turn ended");
    assert!(second_turn - queued_at >= u128::from(TURN_START_MS) - 400, "a mid-turn message waits for the rest of the turn");
    assert!(held >= 0 && held < (SLOW_MS as i128) / 2, "a slow frame on the app's connection held its pushes {held} ms");
}
