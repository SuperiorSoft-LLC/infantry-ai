// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! OS-ASK-QUEUE-3: `infantry request post|get|list|cancel`, the agent's command to ask the owner for something through
//! the OS request queue. It sends the `request_post` / `request_get` / `request_list` / `request_cancel` frames on the
//! session's own connection; the daemon stamps who asked. There is deliberately no `answer` word: only the owner answers.

use super::args::Parsed;
use super::cmd_sessions::check_contract;
use super::conn::Envelope;
use super::{CmdResult, Command, Ctx, Getenv, Needs};
use serde_json::{json, Value};

const SESSION_ENV: &str = "INFANTRY_SESSION_ID";

pub const USAGE: &str = "usage: infantry request post --body <form json>|-   |   get <requestId>   |   list   |   cancel <requestId>\n  form json: {\"title\":\"...\",\"body\":\"...\",\"fields\":[{\"name\":\"x\",\"label\":\"...\",\"kind\":\"text|choose|approve|hidden\",\"options\":[{\"label\":\"...\"}]}]}\n  Non-blocking: post prints the requestId and returns; the owner's answer arrives as mail in thread request:<requestId>. A hidden field's value goes to the keystore, you get only a secret:<entry> reference. You cannot answer a request.";

fn validate(p: &Parsed, _: Getenv) -> Option<String> {
    let a = |i: usize| p.args.get(i).map(|s| s.trim()).filter(|s| !s.is_empty());
    let ok = match a(0) {
        Some("post") => p.body.is_some() && p.args.len() == 1,
        Some("get") | Some("cancel") => a(1).is_some() && p.args.len() == 2,
        Some("list") => p.args.len() == 1,
        _ => false,
    };
    (!ok).then(|| USAGE.to_string())
}

fn session_of(ctx: &Ctx) -> Option<String> {
    ctx.env(SESSION_ENV).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The frame to send for the words, or the usage error. Pure so it is testable.
pub fn frame_for(args: &[String], form: Option<&str>) -> Result<(&'static str, &'static str, String), String> {
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("post"), _) => {
            let f = form.ok_or_else(|| USAGE.to_string())?;
            serde_json::from_str::<Value>(f).map_err(|e| format!("error: the form is not valid JSON: {e}"))?;
            Ok(("request_post", "request_posted", f.to_string()))
        }
        (Some("get"), Some(id)) => Ok(("request_get", "request", json!({"requestId": id.trim()}).to_string())),
        (Some("cancel"), Some(id)) => Ok(("request_cancel", "request", json!({"requestId": id.trim()}).to_string())),
        (Some("list"), _) => Ok(("request_list", "requests", String::new())),
        _ => Err(USAGE.to_string()),
    }
}

fn run(ctx: &mut Ctx, p: &Parsed) -> CmdResult {
    check_contract(ctx)?;
    let Some(session) = session_of(ctx) else {
        ctx.err("error: infantry request is for an agent session (no INFANTRY_SESSION_ID); the owner answers in the app");
        return Ok(2);
    };
    let form = match p.body.as_deref() {
        Some("-") => Some(ctx.io.stdin()),
        Some(b) => Some(b.to_string()),
        None => None,
    };
    let (kind, answer, data) = match frame_for(&p.args, form.as_deref()) {
        Ok(x) => x,
        Err(e) => {
            ctx.err(e);
            return Ok(2);
        }
    };
    let a = ctx.stream().request(&Envelope::new(kind, data).with_session(Some(session.clone())), answer, kind, kind != "request_post")?;
    // `list` is the whole queue: an agent sees only its own rows.
    let out = if kind == "request_list" {
        let rows: Vec<Value> = serde_json::from_str(&a.data).unwrap_or_default();
        let mine: Vec<Value> = rows.into_iter().filter(|r| r["sessionId"].as_str() == Some(session.as_str())).collect();
        serde_json::to_string_pretty(&mine).unwrap_or_default()
    } else {
        a.data
    };
    ctx.out(out);
    Ok(0)
}

pub static REQUEST: Command = Command { name: "request", needs: Needs::Stream, validate, run };

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn the_words_map_to_frames_and_there_is_no_answer_word() {
        assert_eq!(frame_for(&w(&["post"]), Some("{\"title\":\"t\"}")).unwrap().0, "request_post");
        assert_eq!(frame_for(&w(&["get", "abc"]), None).unwrap().0, "request_get");
        assert_eq!(frame_for(&w(&["list"]), None).unwrap().0, "request_list");
        assert_eq!(frame_for(&w(&["cancel", "abc"]), None).unwrap().0, "request_cancel");
        assert!(frame_for(&w(&["answer", "abc"]), None).is_err());
        assert!(frame_for(&w(&["post"]), Some("not json")).is_err());
    }
}
