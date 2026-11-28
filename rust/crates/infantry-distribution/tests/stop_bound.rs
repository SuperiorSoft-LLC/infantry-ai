// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! DAEMON-HANG-1: a stop ends within its bound (`limits.health.stopBoundSec`) even while a tool call is still running on
//! the blocking pool. Before, the runtime's drop waited for every blocking task, so one stuck `plugin_tool_call` kept
//! `battalion_app_run` (and the app's window) from ever returning: "the daemon would not shut down".
//!
//! The library entry runs as BattalionOS's worker runs it; the stuck call is an `infantry_exec` of a 300 s sleep. Temp state
//! dir, port 0, every INFANTRY_*, AGENTHQ_*, BATTALION_* variable removed.

use infantry_conformance::client::Client;
use std::path::Path;
use std::time::{Duration, Instant};

fn scrub_env() {
    for (k, _) in std::env::vars() {
        let u = k.to_ascii_uppercase();
        if u.starts_with("INFANTRY_") || u.starts_with("AGENTHQ_") || u.starts_with("BATTALION_") {
            std::env::remove_var(k);
        }
    }
}

fn wait_for<T>(secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn sleep_command() -> serde_json::Value {
    if cfg!(windows) {
        serde_json::json!(["ping", "-n", "300", "127.0.0.1"])
    } else {
        serde_json::json!(["sleep", "300"])
    }
}

fn port(state: &Path) -> u16 {
    wait_for(60, || std::fs::read_to_string(state.join("daemon.port")).ok().and_then(|p| p.trim().parse().ok()))
}

#[test]
fn a_stop_ends_within_its_bound_while_a_tool_call_is_still_running() {
    scrub_env();
    let d = tempfile::tempdir().unwrap();
    let state = d.path().join("state");
    let args: Vec<String> = ["--port", "0", "--lock-wait-secs", "0", "--state-dir"].iter().map(|s| s.to_string()).chain([state.to_string_lossy().into_owned()]).collect();
    let lib = std::thread::spawn(move || infantry_distribution::run_checked(args));
    let p = port(&state);

    let mut c = Client::connect(&format!("ws://127.0.0.1:{p}/ws"), None).unwrap();
    let t = Duration::from_secs(30);
    c.wait_for(t, |e| e.r#type == "ready").unwrap();
    for (k, v) in [("scripting.exec.enabled", "true"), ("limits.health.stopBoundSec", "3")] {
        c.send_frame("settings_set", &serde_json::json!({"key": k, "value": v}).to_string(), None).unwrap();
    }
    std::thread::sleep(Duration::from_millis(500));
    let call = serde_json::json!({"name": "infantry_exec", "arguments": {"command": sleep_command(), "timeoutSec": 300, "cwd": d.path().to_string_lossy()}, "client": {}});
    c.send_frame("plugin_tool_call", &call.to_string(), None).unwrap();
    // The call is running (it never answers within this test).
    if let Ok(e) = c.wait_for(Duration::from_secs(3), |e| e.r#type == "plugin_tool_result") {
        panic!("the sleep answered early: {}", e.data);
    }

    let stopped = Instant::now();
    infantry_distribution::STOP.notify_one();
    let end = stopped + Duration::from_secs(30);
    while !lib.is_finished() {
        assert!(Instant::now() < end, "the daemon did not stop within 30 s while a tool call was running (bound 3 s)");
        std::thread::sleep(Duration::from_millis(100));
    }
    lib.join().unwrap().expect("a clean stop");
    assert!(stopped.elapsed() < Duration::from_secs(20), "the stop took {:?}", stopped.elapsed());
    assert!(!state.join("daemon.port").exists(), "a stopped daemon leaves no port file");
}
