// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! AGENTS-UNBLOCK-1: a pending prompt (a harness permission prompt, a question an agent is blocked on) is also shown in the host's
//! pop-up (the OS ask queue, [HostQueue]). The owner's answer there answers the prompt; an answer in the Infantry window closes the
//! pop-up. The card in Infantry stays: whichever is answered first wins. A sensitive call (signing, installing, deleting, money,
//! public: [never_standing]) is not offered "Always allow".
//!
//! Nothing here blocks: [PromptForwarder::poll] runs on the daemon's timer, like `OsRequests::poll_forwarded`.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use infantry_protocol::prompts::{prompt_decisions as dec, prompt_kinds as kinds, PromptRequest, PromptResponse};
use serde_json::{json, Value};

use super::approvals::never_standing;
use super::prompts::PendingPrompts;
use super::requests::HostQueue;

pub const LABEL_ONCE: &str = "Allow once";
pub const LABEL_SESSION: &str = "Allow for this session";
pub const LABEL_ALWAYS: &str = "Always allow";
pub const LABEL_DENY: &str = "Deny";
/// The pop-up's answer is read as the owner's own.
const OWNER: &str = "owner";

struct Sent {
    host_id: String,
    agent: String,
    /// The host's pop-up ended without an answer for a question: leave it to the Infantry card, do not post again.
    settled: bool,
}

pub struct PromptForwarder {
    prompts: Arc<PendingPrompts>,
    queue: RwLock<Option<Arc<dyn HostQueue>>>,
    /// session id -> the name the pop-up shows.
    name_of: Arc<dyn Fn(&str) -> String + Send + Sync>,
    sent: Mutex<HashMap<String, Sent>>,
}

fn key_of(session: &str) -> String {
    session.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).take(64).collect()
}

impl PromptForwarder {
    pub fn new(prompts: Arc<PendingPrompts>, name_of: Arc<dyn Fn(&str) -> String + Send + Sync>) -> Self {
        PromptForwarder { prompts, queue: RwLock::new(None), name_of, sent: Mutex::new(HashMap::new()) }
    }

    pub fn set_host_queue(&self, q: Arc<dyn HostQueue>) {
        *self.queue.write().unwrap() = Some(q);
    }

    fn form(&self, r: &PromptRequest) -> Value {
        let opt = |l: &str| json!({ "label": l });
        let (title, body, fields) = if r.kind == kinds::TOOL_APPROVAL {
            let tool = r.tool.clone().unwrap_or_default();
            let input = r.input.clone().unwrap_or_default();
            let mut options = vec![opt(LABEL_ONCE), opt(LABEL_SESSION)];
            if !never_standing(&tool, &input) {
                options.push(opt(LABEL_ALWAYS));
            }
            options.push(opt(LABEL_DENY));
            (
                format!("Allow {tool}?"),
                input,
                vec![json!({ "name": "decision", "label": "Your decision", "kind": "choose", "required": true, "options": options })],
            )
        } else {
            let mut fields = vec![json!({
                "name": "answer", "label": "Your answer", "kind": "choose", "required": !r.allow_other, "multi": r.multi_select,
                "options": r.options.iter().map(|o| json!({ "label": o.label, "description": o.description })).collect::<Vec<_>>()
            })];
            if r.allow_other {
                fields.push(json!({ "name": "other", "label": "Or your own answer", "kind": "text", "required": false }));
            }
            (r.question.clone().unwrap_or_else(|| "A question".into()), String::new(), fields)
        };
        json!({ "title": title.chars().take(200).collect::<String>(), "body": body, "fields": fields,
                "onBehalf": { "id": key_of(&r.session_id), "name": (self.name_of)(&r.session_id).chars().take(80).collect::<String>() } })
    }

    fn response(r: &PromptRequest, state: &Value) -> Option<PromptResponse> {
        let values = state.get("values")?;
        let first = |v: &Value| match v {
            Value::String(s) => Some(s.clone()),
            Value::Array(a) => a.first().and_then(Value::as_str).map(str::to_string),
            _ => None,
        };
        if r.kind == kinds::TOOL_APPROVAL {
            let decision = match first(values.get("decision")?)?.as_str() {
                LABEL_ONCE => dec::ALLOW_ONCE,
                LABEL_SESSION => dec::ALLOW_SESSION,
                LABEL_ALWAYS => dec::ALLOW_ALWAYS,
                _ => dec::DENY,
            };
            return Some(PromptResponse { prompt_id: r.prompt_id.clone(), decision: Some(decision.into()), answers: vec![], other_text: None });
        }
        let answers: Vec<String> = match values.get("answer") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            _ => vec![],
        };
        let other_text = values.get("other").and_then(Value::as_str).map(str::to_string);
        Some(PromptResponse { prompt_id: r.prompt_id.clone(), decision: None, answers, other_text })
    }

    /// Posts every open owner prompt not yet in the host's queue, answers the prompts the owner answered there, withdraws the
    /// pop-ups of prompts closed elsewhere.
    pub fn poll(&self) {
        let Some(q) = self.queue.read().unwrap().clone() else { return };
        let open = self.prompts.snapshot();
        for r in &open {
            // A routed card is the PM's first; it reaches the pop-up when the PM hands it to the owner (route cleared).
            if r.route.is_some() || self.sent.lock().unwrap().contains_key(&r.prompt_id) {
                continue;
            }
            if let Ok(out) = q.call("ask.post", &self.form(r)) {
                if let Some(id) = out.get("id").and_then(Value::as_str) {
                    self.sent.lock().unwrap().insert(r.prompt_id.clone(), Sent { host_id: id.into(), agent: key_of(&r.session_id), settled: false });
                }
            }
        }
        let ids: Vec<(String, String, String, bool)> = self.sent.lock().unwrap().iter().map(|(k, s)| (k.clone(), s.host_id.clone(), s.agent.clone(), s.settled)).collect();
        for (pid, hid, agent, settled) in ids {
            let Some(req) = open.iter().find(|r| r.prompt_id == pid) else {
                // Closed in Infantry (answered, timed out, session ended): take the pop-up down.
                if !settled {
                    let _ = q.call("ask.cancel", &json!({ "id": hid, "agent": agent }));
                }
                self.sent.lock().unwrap().remove(&pid);
                continue;
            };
            if settled {
                continue;
            }
            let state = match q.call("ask.get", &json!({ "id": hid, "agent": agent })) {
                Ok(s) => s,
                Err(e) if e.code == "gone" => json!({ "state": "superseded" }),
                Err(_) => continue,
            };
            match state.get("state").and_then(Value::as_str).unwrap_or("open") {
                "open" => {}
                "answered" => {
                    if let Some(resp) = Self::response(req, &state) {
                        let _ = self.prompts.respond(&resp, OWNER);
                    }
                    self.sent.lock().unwrap().remove(&pid);
                }
                _ => {
                    // The owner declined or the host restarted. A tool approval is a no; a question stays on the Infantry card.
                    if req.kind == kinds::TOOL_APPROVAL {
                        let deny = PromptResponse { prompt_id: pid.clone(), decision: Some(dec::DENY.into()), answers: vec![], other_text: None };
                        let _ = self.prompts.respond(&deny, OWNER);
                        self.sent.lock().unwrap().remove(&pid);
                    } else if let Some(s) = self.sent.lock().unwrap().get_mut(&pid) {
                        s.settled = true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify::prompts::{Decision, TimeoutPolicy};
    use crate::notify::requests::HostError;

    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<(String, Value)>>,
        answer: Mutex<Value>,
    }
    impl HostQueue for Fake {
        fn call(&self, cmd: &str, args: &Value) -> Result<Value, HostError> {
            self.calls.lock().unwrap().push((cmd.into(), args.clone()));
            Ok(match cmd {
                "ask.post" => json!({ "id": "os-1" }),
                "ask.get" => self.answer.lock().unwrap().clone(),
                _ => json!({}),
            })
        }
    }

    fn rig() -> (Arc<PendingPrompts>, PromptForwarder, Arc<Fake>) {
        let p = Arc::new(PendingPrompts::new(None, Arc::new(|_| None), Arc::new(|_| TimeoutPolicy { timeout_ms: 20_000, on_timeout: Decision::Deny }), Arc::new(|| 0)));
        let f = PromptForwarder::new(p.clone(), Arc::new(|_| "worker".into()));
        let fake = Arc::new(Fake::default());
        *fake.answer.lock().unwrap() = json!({ "state": "open" });
        f.set_host_queue(fake.clone());
        (p, f, fake)
    }

    #[tokio::test]
    async fn a_permission_prompt_reaches_the_popup_and_its_answer_resolves_it() {
        let (p, f, fake) = rig();
        let p2 = p.clone();
        let ask = tokio::spawn(async move { p2.request_approval("s1", "Write", "src/a.rs", None).await });
        while p.snapshot().is_empty() {
            tokio::task::yield_now().await;
        }
        f.poll();
        let post = fake.calls.lock().unwrap().iter().find(|c| c.0 == "ask.post").cloned().expect("posted to the host's queue").1;
        assert_eq!(post["title"], "Allow Write?");
        let labels: Vec<&str> = post["fields"][0]["options"].as_array().unwrap().iter().filter_map(|o| o["label"].as_str()).collect();
        assert!(labels.contains(&LABEL_ALWAYS), "{labels:?}");
        f.poll();
        assert_eq!(fake.calls.lock().unwrap().iter().filter(|c| c.0 == "ask.post").count(), 1, "posted once");
        *fake.answer.lock().unwrap() = json!({ "state": "answered", "values": { "decision": LABEL_ONCE } });
        f.poll();
        let out = ask.await.unwrap();
        assert_eq!(out.decision, Decision::AllowOnce);
    }

    #[tokio::test]
    async fn a_sensitive_call_is_not_offered_always_allow() {
        let (p, f, fake) = rig();
        let p2 = p.clone();
        let ask = tokio::spawn(async move { p2.request_approval("s1", "Bash", "rm -rf build", None).await });
        while p.snapshot().is_empty() {
            tokio::task::yield_now().await;
        }
        f.poll();
        let post = fake.calls.lock().unwrap().iter().find(|c| c.0 == "ask.post").cloned().unwrap().1;
        let labels: Vec<&str> = post["fields"][0]["options"].as_array().unwrap().iter().filter_map(|o| o["label"].as_str()).collect();
        assert!(!labels.contains(&LABEL_ALWAYS), "{labels:?}");
        // Even if "always" arrives, it is only once.
        let id = p.snapshot()[0].prompt_id.clone();
        p.respond(&PromptResponse { prompt_id: id, decision: Some(dec::ALLOW_ALWAYS.into()), answers: vec![], other_text: None }, "owner").unwrap();
        assert_eq!(ask.await.unwrap().decision, Decision::AllowOnce);
        assert!(!p.is_allowed_for_session("s1", "Bash"));
    }

    #[tokio::test]
    async fn a_prompt_answered_in_infantry_withdraws_the_popup() {
        let (p, f, fake) = rig();
        let p2 = p.clone();
        let ask = tokio::spawn(async move { p2.request_approval("s1", "Write", "x", None).await });
        while p.snapshot().is_empty() {
            tokio::task::yield_now().await;
        }
        f.poll();
        let id = p.snapshot()[0].prompt_id.clone();
        p.respond(&PromptResponse { prompt_id: id, decision: Some(dec::DENY.into()), answers: vec![], other_text: None }, "owner").unwrap();
        ask.await.unwrap();
        f.poll();
        assert!(fake.calls.lock().unwrap().iter().any(|c| c.0 == "ask.cancel"));
    }
}
