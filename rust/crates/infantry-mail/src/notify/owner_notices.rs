// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! ASK-GLOBAL-1: what reaches the owner must never end in a channel the owner does not see. Mail is the owner's channel;
//! each new mail to the owner (and each owner question, `questions::question_notice`) is also a bus notice routed to
//! `inApp` + `os`, so the app raises a toast and an OS notification and a tap opens that mail. Mail the owner has not
//! read, or a question still open, after `notifications.escalateAfterMin` minutes is escalated ONCE as an urgent notice
//! (urgent: every channel, quiet hours included), so nothing fails silently.
use std::collections::HashSet;

use infantry_protocol::prompts::{question_states as st, OwnerQuestion};

use super::hub::{Notification, NotificationLevel, IN_APP, OS};
use crate::mail::message::{is_owner_address, Message};

/// The source of an owner-mail notice (the app opens the Mail tab at that mail for it).
pub const MAIL_SOURCE: &str = "mail";
/// The setting: minutes before unread owner mail or an open question is escalated (0 = never).
pub const ESCALATE_AFTER_MIN_KEY: &str = "notifications.escalateAfterMin";
pub const DEFAULT_ESCALATE_AFTER_MIN: i64 = 5;
/// How often the escalation check runs.
pub const ESCALATE_CHECK_MS: u64 = 60_000;

/// The notice id of mail [message_id] (its read dismisses it on every client).
pub fn mail_notice_id(message_id: &str) -> String {
    format!("mail-{message_id}")
}

fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    if line.chars().count() > max {
        format!("{}…", line.chars().take(max).collect::<String>())
    } else {
        line.to_string()
    }
}

/// The notice of a new mail to the owner: who it is from ([from_label], e.g. the sending session's agent or role; else
/// the `from` address), the subject (else the first line) and whether it asks something. None for mail to anyone else,
/// or the owner's own mail.
pub fn mail_notice(m: &Message, from_label: Option<&str>) -> Option<Notification> {
    if !is_owner_address(&m.to) || is_owner_address(&m.from) {
        return None;
    }
    let what = if m.subject.trim().is_empty() { first_line(&m.body, 140) } else { m.subject.trim().to_string() };
    let from = from_label.map(str::trim).filter(|l| !l.is_empty()).unwrap_or(&m.from);
    let title = if m.needs_input { format!("Question from {from} (mail)") } else { format!("Mail from {from}") };
    Some(Notification {
        id: mail_notice_id(&m.id),
        title,
        body: if m.subject.trim().is_empty() { what } else { format!("{what}\n{}", first_line(&m.body, 200)) },
        level: if m.needs_input { NotificationLevel::Warning } else { NotificationLevel::Info },
        source: MAIL_SOURCE.into(),
        dedupe_key: Some(format!("mail:{}", m.id)),
        channels: vec![IN_APP.into(), OS.into()],
        ..Default::default()
    })
}

/// The escalated notices due at [now]: unread owner mail and open questions older than [after_ms], each once
/// ([escalated] remembers them). [after_ms] 0 or less = escalation off. [label] names a mail sender as [mail_notice] does.
/// Each keeps the first notice's source and id with `-overdue` appended (a tap opens the same mail or question).
pub fn overdue(mail: &[Message], questions: &[OwnerQuestion], now: i64, after_ms: i64, escalated: &mut HashSet<String>, label: &dyn Fn(&str) -> Option<String>) -> Vec<Notification> {
    if after_ms <= 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for m in mail {
        let key = mail_notice_id(&m.id);
        if m.read() || m.archived_at.is_some() || now - m.sent_at < after_ms || escalated.contains(&key) {
            continue;
        }
        if let Some(mut n) = mail_notice(m, label(&m.from).as_deref()) {
            escalated.insert(key);
            n.id = format!("{}-overdue", n.id);
            n.title = format!("Unread for {} min: {}", (now - m.sent_at) / 60_000, n.title);
            n.level = NotificationLevel::Urgent;
            n.channels = Vec::new();
            n.dedupe_key = None;
            out.push(n);
        }
    }
    for q in questions {
        let key = super::questions::notice_id(&q.id);
        if q.state != st::OPEN || now - q.created_at < after_ms || escalated.contains(&key) {
            continue;
        }
        if let Some(mut n) = super::questions::question_notice(q, None) {
            escalated.insert(key);
            n.id = format!("{}-overdue", n.id);
            n.title = format!("Waiting {} min: {}", (now - q.created_at) / 60_000, n.title);
            n.level = NotificationLevel::Urgent;
            n.channels = Vec::new();
            n.sticky = false;
            n.dedupe_key = None;
            out.push(n);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use infantry_protocol::prompts::PromptOption;

    fn mail(id: &str, from: &str, to: &str, sent_at: i64) -> Message {
        serde_json::from_value(serde_json::json!({
            "id": id, "threadId": format!("t-{id}"), "seq": 1, "from": from, "to": to, "subject": "Build is green",
            "body": "\n  All 12 checks passed.\nMore.", "sentAt": sent_at, "state": "DELIVERED"
        }))
        .unwrap()
    }

    fn question(id: &str, created_at: i64) -> OwnerQuestion {
        OwnerQuestion {
            id: id.into(), project_id: None, session_id: "s1".into(), agent_id: None, role: Some("fullstack".into()), question: "A or B?".into(),
            options: vec![PromptOption { label: "A".into(), description: String::new() }, PromptOption { label: "B".into(), description: String::new() }],
            recommended: "A".into(), reason: "r".into(), allow_other: true, default_after_min: None, state: st::OPEN.into(), answer: None,
            other_text: None, resolved_by: None, created_at, resolved_at: None, overridden: false,
        }
    }

    #[test]
    fn owner_mail_raises_an_os_notice_and_other_mail_none() {
        let n = mail_notice(&mail("m1", "fullstack", "owner", 0), None).unwrap();
        assert_eq!((n.id.as_str(), n.title.as_str(), n.source.as_str()), ("mail-m1", "Mail from fullstack", MAIL_SOURCE));
        assert_eq!(n.body, "Build is green\nAll 12 checks passed.");
        assert_eq!(n.channels, vec!["inApp".to_string(), "os".to_string()]);
        assert!(mail_notice(&mail("m2", "fullstack", "pm", 0), None).is_none());
        assert!(mail_notice(&mail("m3", "owner", "user", 0), None).is_none());
        assert_eq!(mail_notice(&mail("m5", "3c1c29c1-session", "owner", 0), Some("qa")).unwrap().title, "Mail from qa");
        let mut asks = mail("m4", "pm", "human", 0);
        asks.needs_input = true;
        asks.subject.clear();
        let n = mail_notice(&asks, Some(" ")).unwrap();
        assert_eq!((n.title.as_str(), n.body.as_str(), n.level), ("Question from pm (mail)", "All 12 checks passed.", NotificationLevel::Warning));
    }

    #[test]
    fn unread_mail_and_open_questions_escalate_once_after_the_setting() {
        let min = 60_000;
        let mut read = mail("read", "pm", "owner", 0);
        read.read_at = Some(1);
        let list = vec![mail("old", "pm", "owner", 0), mail("new", "pm", "owner", 4 * min), read, mail("agent", "pm", "qa", 0)];
        let qs = vec![question("q1", 0), OwnerQuestion { state: st::ANSWERED.into(), ..question("q2", 0) }];
        let mut done = HashSet::new();
        let none = |_: &str| None;
        assert!(overdue(&list, &qs, 5 * min, 0, &mut done, &none).is_empty(), "0 = off");
        let due = overdue(&list, &qs, 5 * min, 5 * min, &mut done, &|f: &str| (f == "pm").then(|| "the PM".to_string()));
        assert_eq!(due.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["mail-old-overdue", "question-q1-overdue"]);
        assert!(due.iter().all(|n| n.level == NotificationLevel::Urgent && n.channels.is_empty()));
        assert_eq!(due[0].title, "Unread for 5 min: Mail from the PM");
        assert_eq!((due[0].source.as_str(), due[1].source.as_str()), (MAIL_SOURCE, super::super::questions::NOTICE_SOURCE));
        assert_eq!(due[1].title, "Waiting 5 min: Question from fullstack");
        assert!(overdue(&list, &qs, 6 * min, 5 * min, &mut done, &none).is_empty(), "each escalates once");
        assert_eq!(overdue(&list, &qs, 9 * min, 5 * min, &mut done, &none).iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["mail-new-overdue"]);
    }
}
