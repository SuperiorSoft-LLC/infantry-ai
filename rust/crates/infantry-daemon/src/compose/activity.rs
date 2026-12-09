// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! INF-ASK-WAIT-1: the owner's activity feed. One bounded, live list of what the agents do: a worker started, asked a
//! question (an `infantry_ask`, a blocking question card, an open issue comment), got an answer (and from whom), is
//! waiting, is done, failed, was restarted or unassigned, and the comments on its ticket. Built from the events the
//! daemon already emits (the board's `ticket.*` hooks, `session.needs_input` / `session.input_answered`) and the owner
//! question store; nothing new is stored on disk. `activity_list` answers `activity_items` (newest last); every new
//! item is pushed as `activity_item`. The size is `limits.activity.keep` (default [KEEP]).
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use infantry_core::bus::{EventBus, NamedEvent};
use infantry_core::frames::{Envelope, FrameCtx, FrameUnit, Refusal};
use infantry_protocol::frames as f;
use infantry_protocol::prompts::{question_states as st, OwnerQuestion};
use serde_json::{json, Value};

/// `limits.activity.keep` default: items kept (the oldest drop off).
pub const KEEP: usize = 500;
pub const KEEP_KEY: &str = "limits.activity.keep";
/// One item's detail is cut at this many characters.
pub const DETAIL_MAX: usize = 400;

pub mod kinds {
    pub const STARTED: &str = "started";
    pub const QUESTION: &str = "question";
    pub const ANSWER: &str = "answer";
    pub const WAITING: &str = "waiting";
    pub const DONE: &str = "done";
    pub const FAILED: &str = "failed";
    pub const RESTARTED: &str = "restarted";
    pub const UNASSIGNED: &str = "unassigned";
    pub const COMMENT: &str = "comment";
}

type Title = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
type Keep = Arc<dyn Fn() -> usize + Send + Sync>;

pub struct ActivityFeed {
    items: Mutex<VecDeque<Value>>,
    bus: EventBus,
    /// A ticket's title, for the item's line.
    title: Title,
    keep: Keep,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

fn cut(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(DETAIL_MAX).collect()
}

fn s<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|x| !x.trim().is_empty())
}

impl ActivityFeed {
    pub fn new(bus: EventBus, title: Title, keep: Keep, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Arc<Self> {
        Arc::new(ActivityFeed { items: Mutex::new(VecDeque::new()), bus, title, keep, clock })
    }

    /// The feed, oldest first.
    pub fn list(&self) -> Vec<Value> {
        self.items.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect()
    }

    /// Adds one item and pushes it to every client.
    pub fn add(&self, kind: &str, title: String, detail: &str, ticket: Option<&str>, session: Option<&str>, project: Option<&str>, by: Option<&str>) {
        let at = (self.clock)();
        let item = json!({
            "id": format!("act-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            "at": at, "kind": kind, "title": title, "detail": cut(detail),
            "ticketId": ticket, "sessionId": session, "projectId": project, "by": by,
        });
        {
            let mut items = self.items.lock().unwrap_or_else(|p| p.into_inner());
            items.push_back(item.clone());
            let keep = (self.keep)().max(1);
            while items.len() > keep {
                items.pop_front();
            }
        }
        self.bus.publish(Envelope::new(f::ACTIVITY_ITEM, item.to_string()));
    }

    fn ticket_label(&self, ticket: Option<&str>) -> String {
        match ticket {
            Some(t) => {
                let short: String = t.trim_start_matches("ticket-").chars().take(8).collect();
                match (self.title)(t) {
                    Some(title) => format!("{short} \"{}\"", title.chars().take(60).collect::<String>()),
                    None => short,
                }
            }
            None => String::new(),
        }
    }

    /// One named bus event, when it is activity.
    pub fn on_event(&self, e: &NamedEvent) {
        let p = &e.payload;
        let (ticket, project) = (s(p, "ticketId"), s(p, "projectId"));
        let session = s(p, "sessionId");
        let on = || self.ticket_label(ticket);
        match e.name.as_str() {
            "ticket.started" => {
                let who = s(p, "role").or(s(p, "agentId")).unwrap_or("worker");
                let how = [s(p, "provider"), s(p, "model")].into_iter().flatten().collect::<Vec<_>>().join(" ");
                self.add(kinds::STARTED, format!("{who} started {}", on()), &how, ticket, session, project, None);
            }
            "ticket.done" => self.add(kinds::DONE, format!("Done: {}", on()), "", ticket, session, project, None),
            "ticket.run_failed" => self.add(kinds::FAILED, format!("Worker failed: {}", on()), s(p, "detail").unwrap_or(""), ticket, session, project, None),
            "ticket.run_waiting" => self.add(kinds::WAITING, format!("Worker waits for an answer: {}", on()), s(p, "reason").unwrap_or(""), ticket, session, project, None),
            "ticket.run_restarted" => self.add(kinds::RESTARTED, format!("Worker restarted ({}): {}", s(p, "mode").unwrap_or("?"), on()), s(p, "detail").unwrap_or(""), ticket, session, project, None),
            "ticket.unassigned" => self.add(kinds::UNASSIGNED, format!("Worker taken off {}", on()), s(p, "note").unwrap_or(""), ticket, session, project, None),
            "ticket.commented" => {
                let kind = s(p, "commentKind").unwrap_or("note");
                // A done comment is the `ticket.done` item; a daemon note is its own event's item.
                if kind == "done" || s(p, "authorKind") == Some("daemon") {
                    return;
                }
                let author = s(p, "author").unwrap_or("?");
                let session = s(p, "authorSession");
                let (k, title) = if kind == "issue" && s(p, "commentState") != Some("resolved") {
                    (kinds::QUESTION, format!("Question from {author} on {}", on()))
                } else {
                    (kinds::COMMENT, format!("{author} commented ({kind}) on {}", on()))
                };
                self.add(k, title, s(p, "bodyPreview").unwrap_or(""), ticket, session, project, Some(author));
            }
            "session.needs_input" => {
                let what = s(p, "question").or(s(p, "tool")).unwrap_or("");
                let route = s(p, "route").unwrap_or("owner");
                self.add(kinds::QUESTION, format!("Session {} is blocked on a question {}", session.map(|x| x.chars().take(8).collect::<String>()).unwrap_or_default(), on()), &format!("{what} (to: {route})"), ticket, session, project, None);
            }
            "session.input_answered" => {
                let by = s(p, "resolvedBy");
                self.add(kinds::ANSWER, format!("Answered ({}) {}", s(p, "outcome").unwrap_or("?"), on()), "", ticket, session, project, by);
            }
            _ => {}
        }
    }

    /// An owner question (`infantry_ask`) changed: asked, answered (by the owner or the PM), auto-picked, cancelled.
    pub fn on_question(&self, q: &OwnerQuestion, ticket: Option<&str>) {
        let who = q.role.clone().or(q.agent_id.clone()).unwrap_or_else(|| q.session_id.chars().take(8).collect());
        let on = self.ticket_label(ticket);
        let on = if on.is_empty() { String::new() } else { format!(" on {on}") };
        match q.state.as_str() {
            st::OPEN => self.add(kinds::QUESTION, format!("Question from {who}{on}"), &q.question, ticket, Some(&q.session_id), q.project_id.as_deref(), Some(&who)),
            st::ANSWERED | st::AUTO => {
                let by = if q.state == st::AUTO { "auto-pick".to_string() } else { infantry_mail::notify::questions::answerer(q).to_string() };
                let choice = q.answer.clone().or(q.other_text.clone()).unwrap_or_default();
                self.add(kinds::ANSWER, format!("{by} answered {who}'s question{on}"), &format!("{} -> {choice}", q.question), ticket, Some(&q.session_id), q.project_id.as_deref(), Some(&by));
            }
            other => self.add(kinds::ANSWER, format!("{who}'s question {other}{on}"), &q.question, ticket, Some(&q.session_id), q.project_id.as_deref(), None),
        }
    }

    /// Follows the named events until the bus closes.
    pub fn follow(self: &Arc<Self>, handle: &tokio::runtime::Handle) {
        let mut rx = self.bus.subscribe_events();
        let me = self.clone();
        handle.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(e) => me.on_event(&e),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
    }
}

pub struct ActivityUnit {
    pub feed: Arc<ActivityFeed>,
}

impl FrameUnit for ActivityUnit {
    fn name(&self) -> &'static str {
        "activity"
    }

    fn frames(&self) -> &'static [&'static str] {
        &[f::ACTIVITY_LIST]
    }

    fn handle(&self, env: &Envelope, _ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        // `activity_list` `"<projectId>"?`: one project's items (and those of no project), else all.
        let wanted = env.data.trim().trim_matches('"').to_string();
        let items: Vec<Value> = self.feed.list().into_iter().filter(|i| wanted.is_empty() || i["projectId"].is_null() || i["projectId"].as_str() == Some(wanted.as_str())).collect();
        let mut out = Envelope::new(f::ACTIVITY_ITEMS, Value::Array(items).to_string());
        out.request_id = env.request_id.clone();
        Ok(vec![out])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed() -> (Arc<ActivityFeed>, tokio::sync::broadcast::Receiver<Envelope>) {
        let bus = EventBus::new(64);
        let rx = bus.subscribe();
        let f = ActivityFeed::new(bus, Arc::new(|t: &str| (t == "ticket-00000001").then(|| "Fix the thing".to_string())), Arc::new(|| 3), Arc::new(|| 42));
        (f, rx)
    }

    fn ev(name: &str, p: Value) -> NamedEvent {
        NamedEvent { name: name.into(), payload: p }
    }

    #[test]
    fn worker_events_become_one_item_each_and_are_pushed() {
        let (f, mut rx) = feed();
        f.on_event(&ev("ticket.started", json!({"ticketId": "ticket-00000001", "projectId": "p", "sessionId": "s1", "role": "backend"})));
        f.on_event(&ev("ticket.commented", json!({"ticketId": "ticket-00000001", "author": "backend", "bodyPreview": "Which db?", "commentKind": "issue", "commentState": "open", "authorKind": "session", "authorSession": "s1"})));
        f.on_event(&ev("ticket.commented", json!({"ticketId": "ticket-00000001", "author": "daemon", "bodyPreview": "[AUTOMATIC] x", "commentKind": "note", "authorKind": "daemon"})));
        f.on_event(&ev("ticket.run_waiting", json!({"ticketId": "ticket-00000001", "sessionId": "s1", "reason": "open question abc"})));
        f.on_event(&ev("session.turn_started", json!({"sessionId": "s1"})));
        let items = f.list();
        assert_eq!(items.iter().map(|i| i["kind"].as_str().unwrap()).collect::<Vec<_>>(), vec!["started", "question", "waiting"], "a daemon note and a non-activity event add nothing");
        assert_eq!(items[0]["title"], "backend started 00000001 \"Fix the thing\"");
        assert_eq!(items[1]["detail"], "Which db?");
        assert_eq!(rx.try_recv().unwrap().r#type, f::ACTIVITY_ITEM);
    }

    #[test]
    fn the_feed_keeps_the_newest_items_only() {
        let (f, _rx) = feed();
        for i in 0..5 {
            f.on_event(&ev("ticket.done", json!({"ticketId": format!("ticket-0000000{i}")})));
        }
        let items = f.list();
        assert_eq!(items.len(), 3);
        assert_eq!(items[2]["ticketId"], "ticket-00000004");
    }

    #[test]
    fn a_question_and_its_answer_name_who_answered() {
        let (f, _rx) = feed();
        let mut q: OwnerQuestion = serde_json::from_value(json!({
            "id": "q1", "projectId": null, "sessionId": "s1", "agentId": null, "role": "backend", "question": "Which db?",
            "options": [{"label": "sqlite"}, {"label": "pg"}], "recommended": "sqlite", "reason": "small", "allowOther": true,
            "defaultAfterMin": null, "state": "open", "answer": null, "otherText": null, "resolvedBy": null, "createdAt": 1,
            "resolvedAt": null, "overridden": false,
        }))
        .unwrap();
        f.on_question(&q, Some("ticket-00000001"));
        q.state = "answered".into();
        q.answer = Some("sqlite".into());
        q.resolved_by = Some("pm:abcd1234".into());
        f.on_question(&q, Some("ticket-00000001"));
        let items = f.list();
        assert_eq!(items[0]["kind"], "question");
        assert_eq!(items[1]["kind"], "answer");
        assert_eq!(items[1]["by"], "PM");
        assert!(items[1]["detail"].as_str().unwrap().ends_with("-> sqlite"));
    }
}
