// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! CAL-AGENT-1: ask an app on the person's BattalionOS to run one of its actions (app.json `actions`, e.g. a calendar's
//! `events.add`). This only WRITES a request into the OS's inbox (`<home>/inbox/<rid>.json`, op `action`) and reads the
//! OS's answer, the same inbox as a personal app ([`crate::personalapp`]). The OS asks the person before any action that
//! changes something (one request = one approval, however many items it carries); the app's own page runs it, so the
//! open app shows the change. Nothing here touches an app's files. Format: BattalionOS docs/apps/app-actions.md.

use serde_json::{json, Value};
use std::fs;
use std::path::Path;

pub const MCP_NAME: &str = "infantry_app_action";
pub const MCP_DESCRIPTOR: &str = r#"{"name":"infantry_app_action","description":"Ask an app on the person's BattalionOS to run one of the actions it offers (its app.json `actions`), e.g. app battalion-calendar, action events.add with args {events:[{title,start,end}]}. Reads (events.list) run at once; anything that changes something waits for the person's Allow / Decline in their BattalionOS window, which shows the exact arguments. Send many items in ONE call (a week of shifts): that is one approval. Answers done (with the app's result), declined, refused, failed, or waiting (call again with requestId).","inputSchema":{"type":"object","properties":{"app":{"type":"string","description":"The app id (e.g. battalion-calendar)."},"action":{"type":"string","description":"The action name the app declares (e.g. events.add, events.list)."},"args":{"description":"The action's arguments (any JSON the app's action takes)."},"agent":{"type":"string","description":"The name the approval shows (default: your role)."},"requestId":{"type":"string","description":"Read the answer to an earlier request instead of sending one."},"waitSec":{"type":"number","description":"How long to wait for the answer (default 30 s)."}},"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false}}"#;

fn valid_name(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
}

/// Write an action request; returns its id.
pub fn request(home: &Path, app: &str, action: &str, args: Option<&Value>, agent: &str) -> Result<String, String> {
    let agent = agent.trim();
    if agent.is_empty() || agent.len() > 80 {
        return Err("the agent name is 1 to 80 characters".into());
    }
    if !valid_name(app, 64) {
        return Err(format!("'{app}' is not an app id"));
    }
    if !valid_name(action, 64) || !action.starts_with(|c: char| c.is_ascii_lowercase()) {
        return Err(format!("'{action}' is not an action name (e.g. events.add)"));
    }
    let inbox = home.join("inbox");
    fs::create_dir_all(&inbox).map_err(|e| format!("cannot create {}: {e}", inbox.display()))?;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    let rid = format!("a{t}-{}", std::process::id());
    let mut body = json!({"schema": 1, "op": "action", "id": app, "action": action, "agent": agent});
    if let Some(a) = args {
        body["args"] = a.clone();
    }
    let tmp = inbox.join(format!("{rid}.tmp"));
    fs::write(&tmp, body.to_string()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, inbox.join(format!("{rid}.json"))).map_err(|e| e.to_string())?;
    Ok(rid)
}

/// One line for the agent, then the answer (with the app's `result`).
pub fn summary(v: &Value) -> String {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
    let next = match s("state") {
        "waiting" => " If it changes something, the person answers in their BattalionOS window (Allow / Decline); read the answer with requestId.",
        _ => "",
    };
    format!("{} (requestId {}): {}.{next}\n{v}", s("state"), s("rid"), s("message"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::personalapp::{answer, valid_rid};
    use std::time::Duration;

    fn tmp() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("infantry-action-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_request_is_only_a_file_in_the_inbox_and_carries_every_item_in_one_request() {
        let home = tmp();
        let args = json!({"events": [{"title": "a"}, {"title": "b"}, {"title": "c"}]});
        let rid = request(&home, "battalion-calendar", "events.add", Some(&args), "Backend").unwrap();
        assert!(valid_rid(&rid));
        let req: Value = serde_json::from_str(&fs::read_to_string(home.join(format!("inbox/{rid}.json"))).unwrap()).unwrap();
        assert_eq!((req["op"].as_str(), req["id"].as_str(), req["action"].as_str(), req["agent"].as_str()), (Some("action"), Some("battalion-calendar"), Some("events.add"), Some("Backend")));
        assert_eq!(req["args"], args);
        assert!(req.get("approved").is_none(), "a request never carries an answer");
        assert_eq!(fs::read_dir(home.join("inbox")).unwrap().count(), 1);
        assert_eq!(answer(&home, &rid, Duration::from_millis(10), false)["state"], "waiting");
        fs::write(home.join(format!("inbox/{rid}.result.json")), json!({"schema":1,"rid":rid,"state":"done","message":"ran","result":{"added":3}}).to_string()).unwrap();
        let a = answer(&home, &rid, Duration::from_secs(5), false);
        assert!(summary(&a).starts_with("done"));
        assert_eq!(a["result"]["added"], 3);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn bad_input_is_refused() {
        let home = tmp();
        assert!(request(&home, "Bad App", "events.add", None, "a").is_err());
        assert!(request(&home, "app", "../x", None, "a").is_err());
        assert!(request(&home, "app", "events.add", None, " ").is_err());
        let _ = fs::remove_dir_all(&home);
    }
}
