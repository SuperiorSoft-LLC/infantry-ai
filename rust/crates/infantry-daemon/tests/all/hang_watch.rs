// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! DAEMON-HANG-1: a frame that never answers is a hang the daemon notices on its own. The live daemon stopped answering
//! every `plugin_tool_call` for over two hours and nothing was logged: the stuck handlers were detached and forgotten.
//! Now the watchdog writes `health/hangs/hang-*.txt` naming the stuck tool and its session, journals `hang`, and raises
//! one owner notice per hang.
use infantry_conformance::client::Client;
use infantry_daemon::auth::AccessPolicy;
use infantry_daemon::harness::stub::Stub;
use infantry_daemon::server::{self, App};
use infantry_daemon::sessions::{Config, Daemon, FrameUnits};
use infantry_protocol::Envelope;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `plugin_tool_call` blocks until the test releases it; `fast_list` answers at once.
struct Stuck(Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>);

impl FrameUnits for Stuck {
    fn owns(&self, ty: &str) -> bool {
        ty == "plugin_tool_call" || ty == "fast_list"
    }
    fn handle(&self, env: Envelope, _owner: bool) -> Vec<String> {
        if env.r#type == "plugin_tool_call" {
            if let Some(rx) = self.0.lock().unwrap().take() {
                let _ = rx.recv_timeout(Duration::from_secs(60));
            }
        }
        vec![serde_json::to_string(&Envelope::new("done", env.r#type)).unwrap()]
    }
    fn hello(&self) -> Vec<String> {
        Vec::new()
    }
    fn http(&self) -> Option<axum::Router> {
        None
    }
}

#[test]
fn a_tool_call_that_never_answers_is_written_journaled_and_raised() {
    let dir = std::env::temp_dir().join(format!("infantry-daemon-hang-watch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let notices: Arc<Mutex<Vec<String>>> = Arc::default();
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let (dir, notices) = (dir.clone(), notices.clone());
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async move {
                let daemon = Daemon::new(Arc::new(Stub { start_ms: 300, line_ms: 25 }), Config::new(dir.clone(), dir)).unwrap();
                daemon.set_units(Arc::new(Stuck(Arc::new(Mutex::new(Some(gate))))));
                daemon.health.hangs.set_settings(Arc::new(|k: &str| match k {
                    "limits.health.hangAfterSec" | "limits.health.hangCheckSec" => Some(serde_json::json!(1)),
                    _ => None,
                }));
                daemon.health.hangs.set_notice(Arc::new(move |t: &str, b: &str| notices.lock().unwrap().push(format!("{t}: {b}"))));
                let policy = Arc::new(AccessPolicy::new("127.0.0.1", None).unwrap());
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                tx.send(listener.local_addr().unwrap().port()).unwrap();
                server::serve(listener, App { daemon, policy }, std::future::pending()).await.unwrap();
            });
        });
    }
    let port = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let mut c = Client::connect(&format!("ws://127.0.0.1:{port}"), None).unwrap();
    let t = Duration::from_secs(20);
    c.wait_for(t, |e| e.r#type == "ready").unwrap();
    let call = serde_json::json!({"name": "infantry_ticket_close", "arguments": {}, "client": {"sessionId": "sess-hung-1"}});
    c.send_frame("plugin_tool_call", &call.to_string(), None).unwrap();

    let hangs = dir.join("health").join("hangs");
    let end = Instant::now() + Duration::from_secs(20);
    let file = loop {
        let found = std::fs::read_dir(&hangs).ok().and_then(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.file_name().unwrap().to_string_lossy().starts_with("hang-")));
        if let Some(f) = found {
            break f;
        }
        assert!(Instant::now() < end, "no hang file within 20 s of a call stuck past the 1 s threshold");
        std::thread::sleep(Duration::from_millis(200));
    };
    std::thread::sleep(Duration::from_millis(300));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("plugin_tool_call infantry_ticket_close session=sess-hung-1"), "{text}");
    assert!(text.contains("stalled calls (1)") && text.contains("runtime:"), "{text}");
    let events = std::fs::read_to_string(dir.join("health").join("events.jsonl")).unwrap_or_default();
    assert!(events.lines().any(|l| l.contains("\"kind\":\"hang\"") && l.contains("infantry_ticket_close")), "{events}");
    // The other frames are still answered while the call hangs, and one hang raises one notice.
    c.send_frame("fast_list", "", None).unwrap();
    c.wait_for(t, |e| e.r#type == "done" && e.data == "fast_list").unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    let n = notices.lock().unwrap().clone();
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(n[0].contains("infantry_ticket_close"), "{n:?}");
    assert_eq!(std::fs::read_dir(&hangs).unwrap().count(), 1, "one hang, one file");
    release.send(()).unwrap();
    c.wait_for(t, |e| e.r#type == "done" && e.data == "plugin_tool_call").unwrap();
    c.close();
}
