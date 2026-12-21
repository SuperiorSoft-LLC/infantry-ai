// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! PATH-SCOPE-2 live run: a real in-process daemon (port 0, its own state dir) with the REAL claude harness (headless)
//! whose program is a fake CLI. The fake does what claude does with the session's `--settings`: for each file named in the
//! prompt it POSTs a PreToolUse `Write` call to the hook URL, waits for the reply and prints it as the assistant's text.
//! A test client (a websocket) answers the owner's card. What it does NOT cover: claude itself deciding to call a write
//! tool, its own permission flow after an `allow`, and the interactive (pty) mode.
use infantry_conformance::client::Client;
use infantry_daemon::auth::AccessPolicy;
use infantry_daemon::harness::driven::Driven;
use infantry_daemon::server::{self, App};
use infantry_daemon::sessions::{Config, Daemon};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const TOKEN: &str = "live-token-0123456789abcdef0123456789";
const T: Duration = Duration::from_secs(40);

const FAKE_JS: &str = r#"
const http = require('http');
const argv = process.argv.slice(2);
const settings = JSON.parse(argv[argv.indexOf('--settings') + 1]);
const entry = settings.hooks.PreToolUse.find(e => /Write/.test(e.matcher || ''));
const url = new URL(entry.hooks[0].url);
let prompt = '';
process.stdin.on('data', d => prompt += d);
process.stdin.on('end', async () => {
  const files = prompt.replace(/^WRITE /, '').trim().split(';').filter(Boolean);
  const out = [];
  for (const f of files) {
    const body = JSON.stringify({hook_event_name: 'PreToolUse', tool_name: 'Write', tool_input: {file_path: f, content: 'x'}});
    const reply = await new Promise((res, rej) => {
      const r = http.request({host: url.hostname, port: url.port, path: url.pathname, method: 'POST', headers: {'content-type': 'application/json', 'content-length': Buffer.byteLength(body)}}, rs => { let b = ''; rs.on('data', c => b += c); rs.on('end', () => res(b)); });
      r.on('error', rej); r.end(body);
    });
    const o = JSON.parse(reply || '{}').hookSpecificOutput || {};
    out.push(`${f} => ${o.permissionDecision || 'pass'}${o.permissionDecisionReason ? ' | ' + o.permissionDecisionReason : ''}`);
  }
  const text = 'GUARD: ' + out.join(' ## ');
  console.log(JSON.stringify({type: 'system', subtype: 'init', session_id: 'fake'}));
  console.log(JSON.stringify({type: 'assistant', message: {id: 'm1', role: 'assistant', content: [{type: 'text', text}], usage: {input_tokens: 1, output_tokens: 1}}}));
  console.log(JSON.stringify({type: 'result', subtype: 'success', is_error: false, result: text, session_id: 'fake', usage: {input_tokens: 1, output_tokens: 1}}));
});
"#;

fn start(tmp: &Path, program: &Path) -> u16 {
    let (tx, rx) = std::sync::mpsc::channel();
    let dir = tmp.join("state");
    std::fs::create_dir_all(&dir).unwrap();
    let program = program.to_string_lossy().into_owned();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let mut h = infantry_harness_claude::ClaudeHarness::default().headless();
            h.program = program;
            let daemon = Daemon::new(Arc::new(Driven::new(Arc::new(h))), Config::new(dir.clone(), dir.clone())).unwrap();
            infantry_daemon::compose::build(&daemon, &dir).unwrap();
            let policy = Arc::new(AccessPolicy::new("127.0.0.1", Some(TOKEN)).unwrap());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            server::serve(listener, App { daemon, policy }, std::future::pending()).await.unwrap();
        });
    });
    rx.recv_timeout(Duration::from_secs(10)).unwrap()
}

/// Sends a write prompt, answers every card with [answers] in order, returns the assistant's reply and the cards seen.
fn run(c: &mut Client, files: &[&str], answers: &[&str]) -> (String, Vec<Value>) {
    c.send_frame("prompt", &format!("WRITE {}", files.join(";")), None).unwrap();
    let (mut cards, mut next) = (Vec::new(), 0);
    loop {
        let e = c.wait_for(T, |e| matches!(e.r#type.as_str(), "prompt_request" | "text_delta" | "text" | "finished")).expect("a frame");
        match e.r#type.as_str() {
            "prompt_request" => {
                let v: Value = serde_json::from_str(&e.data).unwrap();
                let r = json!({"promptId": v["promptId"], "answers": [answers[next]]});
                next += 1;
                c.send_frame("prompt_response", &r.to_string(), e.session_id.as_deref()).unwrap();
                cards.push(v);
            }
            "finished" => panic!("finished without the guard reply; cards: {cards:?}"),
            _ if e.data.contains("GUARD:") => {
                c.wait_for(T, |f| f.r#type == "finished").expect("the turn ends");
                return (e.data, cards);
            }
            _ => {}
        }
    }
}

#[test]
fn a_session_writes_inside_then_outside_and_the_owner_answers() {
    let tmp = std::env::temp_dir().join(format!("ps2-live-{}", std::process::id()));
    // "Outside" must be neither the temp dir nor the working folder (both are default-allowed): the user's home, in a
    // folder that is never created (the fake CLI writes nothing; the guard only judges the path).
    let home = PathBuf::from(std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap());
    let nowhere = home.join(format!("ps2-never-created-{}", std::process::id()));
    let (allowed, outside): (PathBuf, PathBuf) = (tmp.join("allowed"), nowhere.join("outside"));
    std::fs::create_dir_all(&allowed).unwrap();
    std::fs::write(tmp.join("fake.js"), FAKE_JS).unwrap();
    let cmd = tmp.join("fakeclaude.cmd");
    std::fs::write(&cmd, "@echo off\r\nnode \"%~dp0fake.js\" %*\r\n").unwrap();
    let port = start(&tmp, &cmd);
    let mut c = Client::connect(&format!("ws://127.0.0.1:{port}"), Some(TOKEN)).unwrap();
    c.wait_for(T, |e| e.r#type == "ready").unwrap();
    // The owner's own list, set through the settings frame (per computer, no folder in code).
    c.send_frame("settings_set", &json!({"key": "paths.allowed", "value": [allowed.to_string_lossy()]}).to_string(), None).unwrap();
    c.wait_for(T, |e| e.r#type == "settings").unwrap();

    let inside_file = allowed.join("a.txt").to_string_lossy().into_owned();
    let out1 = outside.join("one.txt").to_string_lossy().into_owned();
    let out2 = outside.join("sub").join("two.txt").to_string_lossy().into_owned();
    let out3 = nowhere.join("elsewhere").join("three.txt").to_string_lossy().into_owned();

    // 1. inside: no card, the write passes.
    let (text, cards) = run(&mut c, &[&inside_file], &[]);
    println!("INSIDE  -> {text}\n  cards: {}", cards.len());
    assert!(cards.is_empty() && text.contains("=> pass"), "{text}");

    // 2. outside, allow once.
    let (text, cards) = run(&mut c, &[&out1], &["Allow once"]);
    println!("OUTSIDE (allow once) -> {text}\n  card: {}", cards[0]["question"]);
    assert_eq!(cards.len(), 1);
    assert!(cards[0]["question"].as_str().unwrap().contains("one.txt"));
    assert_eq!(cards[0]["options"].as_array().unwrap().len(), 2, "Allow once / Deny only");
    assert!(text.contains("=> allow"), "{text}");

    // 3. outside, deny: the agent reads the plain refusal.
    let (text, _) = run(&mut c, &[&out2], &["Deny"]);
    println!("OUTSIDE (deny) -> {text}");
    assert!(text.contains("=> deny") && text.contains("did not allow writing outside the allowed folders") && text.contains("two.txt"), "{text}");

    // 4. PATH-SCOPE-6: no "allow this folder": a second write to the same folder asks again.
    let sib = outside.join("sub").join("four.txt").to_string_lossy().into_owned();
    let (text, cards) = run(&mut c, &[&sib, &out2], &["Allow once", "Allow once"]);
    println!("OUTSIDE (same folder twice) -> {text}\n  cards: {}", cards.len());
    assert_eq!(cards.len(), 2, "every write in that folder asks; nothing is remembered");

    // 5. outside and nobody answers: not run here (timeout = Deny is the unit test); a different folder still asks.
    let (text, cards) = run(&mut c, &[&out3], &["Deny"]);
    assert_eq!(cards.len(), 1);
    assert!(text.contains("=> deny"));

    let log = std::fs::read_to_string(tmp.join("state").join("path-guard.log")).unwrap();
    println!("path-guard.log:\n{log}");
    for w in ["decision=allow-once", "decision=deny"] {
        assert!(log.contains(w), "{w}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// PATH-SCOPE-4: a session named to start in a folder outside the allowed folders is refused, and starts once the owner
/// allows the folder or turns the guard off.
#[test]
fn a_session_will_not_start_outside_the_allowed_folders() {
    let tmp = std::env::temp_dir().join(format!("ps4-live-{}", std::process::id()));
    let home = PathBuf::from(std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap());
    let outside = home.join(format!("ps4-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("fake.js"), FAKE_JS).unwrap();
    let cmd = tmp.join("fakeclaude.cmd");
    std::fs::write(&cmd, "@echo off\r\nnode \"%~dp0fake.js\" %*\r\n").unwrap();
    let port = start(&tmp, &cmd);
    let mut c = Client::connect(&format!("ws://127.0.0.1:{port}"), Some(TOKEN)).unwrap();
    c.wait_for(T, |e| e.r#type == "ready").unwrap();
    let new_in = |c: &mut Client| {
        c.send_frame("new", &json!({"cwd": outside.to_string_lossy()}).to_string(), None).unwrap();
        c.wait_for(T, |e| e.r#type == "error" || e.r#type == "session").expect("an answer")
    };
    let refused = new_in(&mut c);
    assert!(refused.data.contains("outside the allowed folders"), "{} {}", refused.r#type, refused.data);
    // The owner allows the folder: it starts.
    c.send_frame("settings_set", &json!({"key": "paths.allowed", "value": [outside.to_string_lossy()]}).to_string(), None).unwrap();
    c.wait_for(T, |e| e.r#type == "settings").unwrap();
    let ok = new_in(&mut c);
    assert_eq!(ok.r#type, "session", "the session starts once the folder is allowed: {}", ok.data);
    assert!(ok.data.contains("ps4-outside"), "{}", ok.data);
    let _ = std::fs::remove_dir_all(&outside);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// PATH-SCOPE-6 pictures rig (`cargo test -- --ignored serve_for_pictures`, env PS6_DIR = a folder): serves a real daemon
/// (own port, own state dir, no token, a fake claude that REALLY writes the file unless the guard denies it) and, for each
/// `<PS6_DIR>/go-N.txt` holding a path, sends that write as a prompt and records the turn's text in `result-N.txt`.
/// It never answers a card: a browser the test owner drives (Playwright) clicks Allow once / Deny in the real window.
/// Ends when `<PS6_DIR>/stop` appears.
#[test]
#[ignore]
fn serve_for_pictures() {
    let dir = PathBuf::from(std::env::var("PS6_DIR").expect("PS6_DIR"));
    let tmp = dir.join("daemon");
    std::fs::create_dir_all(&tmp).unwrap();
    let js = FAKE_JS.replace("out.push(`${f}", "if (o.permissionDecision !== 'deny') { try { require('fs').mkdirSync(require('path').dirname(f), {recursive: true}); require('fs').writeFileSync(f, 'x'); } catch (e) {} }\n    out.push(`${f}");
    std::fs::write(tmp.join("fake.js"), js).unwrap();
    let cmd = tmp.join("fakeclaude.cmd");
    std::fs::write(&cmd, "@echo off\r\nnode \"%~dp0fake.js\" %*\r\n").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (state, program) = (tmp.join("state"), cmd.to_string_lossy().into_owned());
    std::fs::create_dir_all(&state).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let mut h = infantry_harness_claude::ClaudeHarness::default().headless();
            h.program = program;
            let daemon = Daemon::new(Arc::new(Driven::new(Arc::new(h))), Config::new(state.clone(), state.clone())).unwrap();
            infantry_daemon::compose::build(&daemon, &state).unwrap();
            let policy = Arc::new(AccessPolicy::new("127.0.0.1", None).unwrap());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            server::serve(listener, App { daemon, policy }, std::future::pending()).await.unwrap();
        });
    });
    let port = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    std::fs::write(dir.join("port.txt"), port.to_string()).unwrap();
    let mut c = Client::connect(&format!("ws://127.0.0.1:{port}"), None).unwrap();
    c.wait_for(T, |e| e.r#type == "ready").unwrap();
    let mut n = 1;
    while !dir.join("stop").exists() {
        let go = dir.join(format!("go-{n}.txt"));
        if let Ok(path) = std::fs::read_to_string(&go) {
            c.send_frame("prompt", &format!("WRITE {}", path.trim()), None).unwrap();
            let e = c.wait_for(Duration::from_secs(300), |e| e.data.contains("GUARD:")).expect("the turn's text");
            std::fs::write(dir.join(format!("result-{n}.txt")), e.data).unwrap();
            n += 1;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
