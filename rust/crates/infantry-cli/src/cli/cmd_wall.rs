// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! `infantry wall` (WALL-OFF-1): the OS wall is OFF for every chat unless the owner turns it on for one.
//! `infantry wall show <session>` prints the chat's switch, the log path and the last lines about it;
//! `infantry wall on <session>` / `infantry wall off <session>` set it (owner only: this machine's owner token).
//! A change applies when the chat next starts (restart it).

use super::args::Parsed;
use super::conn::Envelope;
use super::{CmdResult, Command, Ctx, Getenv, Needs};
use serde_json::{json, Value};

const USAGE: &str = "usage: infantry wall show|on|off <session-id>   (the OS wall is off unless turned on for one chat; owner only; applies when the chat next starts)";

fn words(p: &Parsed) -> Vec<String> {
    p.args.iter().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect()
}

fn validate(p: &Parsed, _: Getenv) -> Option<String> {
    let w = words(p);
    let ok = w.len() == 2 && matches!(w[0].to_lowercase().as_str(), "show" | "on" | "off");
    (!ok).then(|| USAGE.to_string())
}

/// The lines `wall show` / `on` / `off` print for the daemon's answer; pure, so it is tested.
pub fn render(a: &Value) -> Vec<String> {
    let id = a["sessionId"].as_str().unwrap_or("");
    let mut out = vec![format!("wall for {id}: {}", if a["on"].as_bool().unwrap_or(false) { "ON" } else { "OFF" }), format!("log: {}", a["logPath"].as_str().unwrap_or(""))];
    for l in a["log"].as_array().cloned().unwrap_or_default() {
        out.push(format!("  {}", l.as_str().unwrap_or("")));
    }
    out
}

fn run(ctx: &mut Ctx, p: &Parsed) -> CmdResult {
    let w = words(p);
    let (verb, session) = (w[0].to_lowercase(), w[1].clone());
    let (frame, body) = match verb.as_str() {
        "show" => ("wall_get", json!({"sessionId": session})),
        v => ("wall_set", json!({"sessionId": session, "on": v == "on"})),
    };
    let a = ctx.stream().request(&Envelope::new(frame, body.to_string()), "wall", frame, true)?;
    let v: Value = serde_json::from_str(&a.data).map_err(|e| format!("unreadable wall answer: {e}"))?;
    for l in render(&v) {
        ctx.out(l);
    }
    if verb != "show" {
        ctx.out("takes effect when the chat next starts: restart it (infantry session restart) to apply it now".to_string());
    }
    Ok(0)
}

pub static WALL: Command = Command { name: "wall", needs: Needs::OwnerStream, validate, run };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_names_the_switch_the_log_and_its_lines() {
        let t = render(&json!({"sessionId": "abc", "on": true, "logPath": "C:/os/Logs/wall/wall.log", "log": ["1 session=abc event=walled"]})).join("\n");
        assert!(t.contains("wall for abc: ON") && t.contains("log: C:/os/Logs/wall/wall.log") && t.contains("event=walled"), "{t}");
        assert!(render(&json!({"sessionId": "abc", "on": false, "logPath": "p", "log": []}))[0].ends_with("OFF"));
    }
}
