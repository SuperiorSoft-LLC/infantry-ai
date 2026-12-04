// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! PERSONAL-APPS-1: hand a built BattalionOS app to the person's own OS as a personal app. This only WRITES a request into
//! the OS's inbox (`<home>/inbox/<rid>.json`) and reads the OS's answer (`<home>/inbox/<rid>.result.json`): the OS shows
//! the person an Install / Decline prompt (the app, this agent, the permissions) and installs only on Install. Nothing
//! here signs, installs or reads a key. Format: BattalionOS docs/apps/personal-apps.md.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MCP_NAME: &str = "infantry_app_install_personal";
pub const MCP_DESCRIPTOR: &str = r#"{"name":"infantry_app_install_personal","description":"Give the person a BattalionOS app you built for them, as a private personal app on their own BattalionOS (never published). Writes a request; their OS shows them the app, your name and the permissions it asks for, with Install / Decline. Nothing installs until they click Install; the OS signs it with its own device key. Answers waiting (tell the person to look at their BattalionOS window), then approved, declined, refused or failed; call again with requestId to read the answer. A later build of the same app id is offered to them as an update.","inputSchema":{"type":"object","properties":{"folder":{"type":"string","description":"The built app folder (dist-app/ with app.json, a project folder with out/, or a .bosapp file)."},"agent":{"type":"string","description":"The name the prompt shows as the maker (default: your role)."},"requestId":{"type":"string","description":"Read the answer to an earlier request instead of sending one."},"waitSec":{"type":"number","description":"How long to wait for the person's answer (default: until the prompt is shown, at most 10 s)."}},"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false}}"#;

pub fn valid_rid(rid: &str) -> bool {
    !rid.is_empty() && rid.len() <= 64 && rid.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !rid.starts_with('-')
}

/// Write a personal-app request; returns its id.
pub fn request(home: &Path, folder: &Path, agent: &str) -> Result<String, String> {
    let agent = agent.trim();
    if agent.is_empty() || agent.len() > 80 {
        return Err("the agent name is 1 to 80 characters".into());
    }
    if !folder.exists() {
        return Err(format!("{} does not exist; build the app first", folder.display()));
    }
    let folder = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
    let inbox = home.join("inbox");
    fs::create_dir_all(&inbox).map_err(|e| format!("cannot create {}: {e}", inbox.display()))?;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    let rid = format!("i{t}-{}", std::process::id());
    let body = json!({"schema": 1, "op": "personal", "folder": folder.display().to_string(), "agent": agent});
    let tmp = inbox.join(format!("{rid}.tmp"));
    fs::write(&tmp, body.to_string()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, inbox.join(format!("{rid}.json"))).map_err(|e| e.to_string())?;
    Ok(rid)
}

/// The OS's answer to `rid`, waiting up to `wait` (`until_prompt`: return as soon as the prompt is shown).
pub fn answer(home: &Path, rid: &str, wait: Duration, until_prompt: bool) -> Value {
    let path: PathBuf = home.join("inbox").join(format!("{rid}.result.json"));
    let start = Instant::now();
    loop {
        let r: Option<Value> = fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok());
        let state = r.as_ref().and_then(|v| v.get("state")).and_then(Value::as_str).unwrap_or("").to_string();
        if (!state.is_empty() && state != "waiting") || (until_prompt && state == "waiting") || start.elapsed() >= wait {
            return r.unwrap_or_else(|| json!({"schema": 1, "rid": rid, "state": "waiting", "message": "no BattalionOS has read the request yet (is it running?); ask again with requestId"}));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// One line for the agent.
pub fn summary(v: &Value) -> String {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("");
    let next = match s("state") {
        "waiting" => " Ask the person to look at their BattalionOS window (Install / Decline); read the answer with requestId.",
        _ => "",
    };
    format!("{} (requestId {}): {}.{next}\n{v}", s("state"), s("rid"), s("message"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("infantry-personal-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_request_is_only_a_file_in_the_inbox_and_the_answer_is_read_back() {
        let (home, app) = (tmp("home"), tmp("app"));
        fs::write(app.join("app.json"), "{}").unwrap();
        let rid = request(&home, &app, "fullstack").unwrap();
        assert!(valid_rid(&rid));
        let req: Value = serde_json::from_str(&fs::read_to_string(home.join(format!("inbox/{rid}.json"))).unwrap()).unwrap();
        assert_eq!(req["op"], "personal");
        assert_eq!(req["agent"], "fullstack");
        assert!(req.get("approved").is_none());
        // Nothing else is written: no key, no repo, no app.
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        // No OS read it yet: waiting, after the wait.
        assert_eq!(answer(&home, &rid, Duration::from_millis(10), true)["state"], "waiting");
        fs::write(home.join(format!("inbox/{rid}.result.json")), json!({"schema":1,"rid":rid,"state":"waiting","message":"waiting for the user's approval"}).to_string()).unwrap();
        assert_eq!(answer(&home, &rid, Duration::from_secs(5), true)["state"], "waiting");
        fs::write(home.join(format!("inbox/{rid}.result.json")), json!({"schema":1,"rid":rid,"state":"declined","message":"the user declined"}).to_string()).unwrap();
        let a = answer(&home, &rid, Duration::from_secs(5), false);
        assert_eq!(a["state"], "declined");
        assert!(summary(&a).starts_with("declined"));
    }

    #[test]
    fn bad_input_is_refused() {
        let home = tmp("home");
        assert!(request(&home, &home.join("missing"), "a").unwrap_err().contains("does not exist"));
        assert!(request(&home, &home, " ").is_err());
        assert!(!valid_rid("../x"));
    }
}
