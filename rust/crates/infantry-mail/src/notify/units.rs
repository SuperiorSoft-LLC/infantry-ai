// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! The notification-side frame units: attention, owner questions, prompts and approval rules, device notify, and
//! the notification bus's owner clicks.
use std::sync::Arc;

use infantry_core::frames::{Envelope, FrameCtx, FrameUnit, Refusal};
use infantry_protocol::frames as f;
use infantry_protocol::prompts::{ApprovalRuleDelete, ApprovalRulesList, ApprovalRulesQuery, PromptAnswer, PromptAsk, PromptResponse, QuestionAnswer, QuestionAsk, QuestionAsked, QuestionCancel};
use serde::Deserialize;
use serde_json::json;

use super::approvals::ApprovalRules;
use super::attention::AttentionStore;
use super::hub::{NotificationActionEvent, NotificationHub, NOTIFICATIONS, NOTIFICATION_ACTION, NOTIFICATION_DISMISS, NOTIFICATION_LIST};
use super::prompts::{PendingPrompts, QuestionSpec};
use super::push::{NotifyRequest, NotifyService, NOTIFY_ACK, NOTIFY_PENDING, NOTIFY_PENDING_LIST, NOTIFY_SOUND, NOTIFY_SOUNDS, NOTIFY_SOUNDS_LIST, NOTIFY_SOUND_GET};
use super::questions::{Asker, OwnerQuestions};
use crate::mail::unit::{json as to_json, reply};

fn err(env: &Envelope, text: String) -> Envelope {
    reply(env, f::ERROR, text)
}

fn parse<T: for<'de> Deserialize<'de>>(env: &Envelope) -> Result<T, Refusal> {
    serde_json::from_str(&env.data).map_err(|_| Refusal::new(&env.r#type, "malformed payload"))
}

// ---- attention ----

pub struct AttentionUnit {
    store: Arc<AttentionStore>,
}

/// `attention_raise` (an `AttentionRaise` object) -> `attention` (the item): a plugin raises an item (a trigger's trip),
/// the Kotlin `Attention.raise` service as a frame. Owner-level: plugins' in-process requests and the owner only.
pub const ATTENTION_RAISE: &str = "attention_raise";

impl AttentionUnit {
    pub fn new(store: Arc<AttentionStore>) -> Self {
        AttentionUnit { store }
    }
}

impl FrameUnit for AttentionUnit {
    fn name(&self) -> &'static str {
        "attention"
    }
    fn frames(&self) -> &'static [&'static str] {
        &[f::ATTENTION_LIST, f::ATTENTION_ACK, ATTENTION_RAISE]
    }
    fn handle(&self, env: &Envelope, ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        match env.r#type.as_str() {
            f::ATTENTION_LIST => Ok(vec![reply(env, f::ATTENTION_ITEMS, to_json(&self.store.list(false)))]),
            ATTENTION_RAISE => {
                if !ctx.owner {
                    return Err(Refusal::new(ATTENTION_RAISE, "owner only"));
                }
                let r: super::attention::AttentionRaise = parse(env)?;
                let item = self.store.raise(&r).map_err(|e| Refusal::new(ATTENTION_RAISE, e))?;
                Ok(vec![reply(env, f::ATTENTION, to_json(&item))])
            }
            _ => {
                // Success answers nothing: the change is broadcast as an `attention` frame.
                self.store.acknowledge(env.data.trim().trim_matches('"')).map_err(|e| Refusal::new(f::ATTENTION_ACK, e))?;
                Ok(vec![])
            }
        }
    }
}

// ---- owner questions ----

/// Resolves an asking session to its agent/role/project.
pub type AskerOf = Arc<dyn Fn(&str) -> Asker + Send + Sync>;

pub struct QuestionsUnit {
    questions: Arc<OwnerQuestions>,
    asker_of: AskerOf,
}

impl QuestionsUnit {
    pub fn new(questions: Arc<OwnerQuestions>, asker_of: AskerOf) -> Self {
        QuestionsUnit { questions, asker_of }
    }
}

impl FrameUnit for QuestionsUnit {
    fn name(&self) -> &'static str {
        "questions"
    }
    fn frames(&self) -> &'static [&'static str] {
        &[f::QUESTION_ASK, f::QUESTION_LIST, f::QUESTION_ANSWER, f::QUESTION_CANCEL]
    }
    fn handle(&self, env: &Envelope, _ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let t = env.r#type.as_str();
        let session = env.session_id.clone().filter(|s| !s.trim().is_empty());
        match t {
            f::QUESTION_ASK => {
                let s = session.ok_or_else(|| Refusal::new(t, "question_ask needs the asking session (sessionId)"))?;
                let ask: QuestionAsk = parse(env)?;
                let q = self.questions.ask(&(self.asker_of)(&s), &ask).map_err(|e| Refusal::new(t, e))?;
                Ok(vec![reply(env, f::QUESTION_ASKED, to_json(&QuestionAsked { question_id: q.id, note: QuestionAsked::NON_BLOCKING_NOTE.into() }))])
            }
            f::QUESTION_LIST => Ok(vec![reply(env, f::QUESTIONS, to_json(&self.questions.list()))]),
            f::QUESTION_ANSWER => {
                if session.is_some() {
                    return Err(Refusal::new(t, "only the owner answers a question; an agent cannot"));
                }
                let a: QuestionAnswer = parse(env)?;
                let q = self.questions.answer(&a).map_err(|e| Refusal::new(t, e))?;
                Ok(vec![reply(env, f::QUESTION, to_json(&q))])
            }
            _ => {
                let c: QuestionCancel = parse(env)?;
                let q = self.questions.cancel(&c.question_id, session.as_deref()).map_err(|e| Refusal::new(t, e))?;
                Ok(vec![reply(env, f::QUESTION, to_json(&q))])
            }
        }
    }
}

// ---- prompts and approval rules ----

pub struct PromptsUnit {
    prompts: Arc<PendingPrompts>,
    rules: Option<Arc<ApprovalRules>>,
}

impl PromptsUnit {
    pub fn new(prompts: Arc<PendingPrompts>, rules: Option<Arc<ApprovalRules>>) -> Self {
        PromptsUnit { prompts, rules }
    }
}

impl FrameUnit for PromptsUnit {
    fn name(&self) -> &'static str {
        "prompts"
    }
    fn frames(&self) -> &'static [&'static str] {
        &[f::PROMPT_RESPONSE, f::PROMPT_ASK, f::APPROVAL_RULES, f::APPROVAL_RULE_DELETE]
    }
    fn handle(&self, env: &Envelope, ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let t = env.r#type.as_str();
        match t {
            f::PROMPT_RESPONSE => {
                let r: PromptResponse = parse(env)?;
                let who = if ctx.owner { "owner".to_string() } else { format!("client:{}", ctx.conn_id) };
                // The resolution is broadcast as `prompt_resolved` by the prompts sink.
                let done = self.prompts.respond(&r, &who).map_err(|e| Refusal::new(t, e))?;
                // An escalation closes nothing, so no `prompt_resolved` is broadcast: the caller gets the outcome itself.
                Ok(if done.outcome == "escalated" { vec![reply(env, f::PROMPT_RESOLVED, to_json(&done))] } else { vec![] })
            }
            // A session's blocking question (Kotlin `prompt_ask`): a card now, its `prompt_answer` (to the asking
            // session) once the owner answers, the timer fires or the session ends.
            f::PROMPT_ASK => {
                let asker = env.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let asker = asker.ok_or_else(|| Refusal::new(t, "no session: the envelope's sessionId names the asking session"))?;
                let ask: PromptAsk = parse(env)?;
                let spec = QuestionSpec::of(&ask).map_err(|e| Refusal::new(t, e))?;
                let rt = tokio::runtime::Handle::try_current().map_err(|_| Refusal::new(t, "no runtime to wait for the answer"))?;
                let (prompts, bus) = (self.prompts.clone(), ctx.bus.clone());
                rt.spawn(async move {
                    let a = prompts.ask_question(&asker, &spec).await;
                    let mut e = Envelope::new(f::PROMPT_ANSWER, to_json(&PromptAnswer { answered: a.answered, answers: a.answers, other_text: a.other_text }));
                    e.session_id = Some(asker);
                    bus.publish(e);
                });
                Ok(vec![])
            }
            f::APPROVAL_RULES => {
                let q: ApprovalRulesQuery = if env.data.trim().is_empty() { ApprovalRulesQuery { project_id: None } } else { parse(env)? };
                let rules = self.rules.as_ref().map(|r| r.list(q.project_id.as_deref())).unwrap_or_default();
                Ok(vec![reply(env, f::APPROVAL_RULES, to_json(&ApprovalRulesList { project_id: q.project_id, rules }))])
            }
            _ => {
                let d: ApprovalRuleDelete = parse(env)?;
                let r = self.rules.as_ref().ok_or_else(|| Refusal::new(t, "no approval rule store"))?;
                let gone = r.delete(&d.rule_id).map_err(|e| Refusal::new(t, e))?;
                let rules = r.list(Some(&gone.project_id));
                Ok(vec![reply(env, f::APPROVAL_RULES, to_json(&ApprovalRulesList { project_id: Some(gone.project_id), rules }))])
            }
        }
    }
}

// ---- device notify ----

#[derive(Deserialize)]
struct Ack {
    id: String,
    #[serde(default)]
    device: Option<String>,
}

#[derive(Deserialize)]
struct SoundGet {
    name: String,
}

#[derive(Deserialize, Default)]
struct PendingQuery {
    #[serde(default)]
    device: Option<String>,
}

pub struct NotifyUnit {
    svc: Arc<NotifyService>,
}

impl NotifyUnit {
    pub fn new(svc: Arc<NotifyService>) -> Self {
        NotifyUnit { svc }
    }
}

impl FrameUnit for NotifyUnit {
    fn name(&self) -> &'static str {
        "notify"
    }
    fn frames(&self) -> &'static [&'static str] {
        &[f::NOTIFY, NOTIFY_ACK, NOTIFY_PENDING, NOTIFY_SOUNDS, NOTIFY_SOUND_GET]
    }
    fn handle(&self, env: &Envelope, _ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let t = env.r#type.as_str();
        match t {
            f::NOTIFY => {
                let req: NotifyRequest = parse(env)?;
                match self.svc.notify(&req, None).map_err(|e| Refusal::new(t, e))? {
                    super::push::NotifyOutcome::Sent { message, silent_reason } => {
                        Ok(vec![reply(env, f::NOTIFY, json!({ "sent": true, "id": message.id, "silentReason": silent_reason }).to_string())])
                    }
                    super::push::NotifyOutcome::Off(why) => Ok(vec![reply(env, f::NOTIFY, json!({ "sent": false, "reason": why }).to_string())]),
                }
            }
            NOTIFY_ACK => {
                let a: Ack = parse(env)?;
                if !self.svc.ack(&a.id, a.device.as_deref()) {
                    return Ok(vec![err(env, format!("unknown notification '{}'", a.id))]);
                }
                Ok(vec![])
            }
            NOTIFY_PENDING => {
                let q: PendingQuery = if env.data.trim().is_empty() { PendingQuery::default() } else { parse(env)? };
                Ok(vec![reply(env, NOTIFY_PENDING_LIST, to_json(&self.svc.pending(q.device.as_deref())))])
            }
            NOTIFY_SOUNDS => Ok(vec![reply(env, NOTIFY_SOUNDS_LIST, to_json(&self.svc.sounds.list()))]),
            _ => {
                let g: SoundGet = parse(env)?;
                use base64::Engine;
                match self.svc.sounds.resolve(Some(&g.name)).map_err(|e| Refusal::new(t, e))? {
                    Some(s) => Ok(vec![reply(env, NOTIFY_SOUND, json!({ "name": s.name, "type": s.r#type, "data": base64::engine::general_purpose::STANDARD.encode(&s.bytes) }).to_string())]),
                    None => Ok(vec![err(env, format!("no sound '{}'", g.name))]),
                }
            }
        }
    }
}

// ---- notification bus clicks ----

pub struct NotificationsUnit {
    hub: Arc<NotificationHub>,
}

impl NotificationsUnit {
    pub fn new(hub: Arc<NotificationHub>) -> Self {
        NotificationsUnit { hub }
    }
}

impl FrameUnit for NotificationsUnit {
    fn name(&self) -> &'static str {
        "notifications"
    }
    fn frames(&self) -> &'static [&'static str] {
        &[NOTIFICATION_ACTION, NOTIFICATION_DISMISS, NOTIFICATION_LIST]
    }
    fn handle(&self, env: &Envelope, ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        match env.r#type.as_str() {
            NOTIFICATION_ACTION => {
                let e: NotificationActionEvent = parse(env)?;
                self.hub.action(&e);
                ctx.bus.emit("notification.action", json!({ "notificationId": e.notification_id, "actionId": e.action_id, "source": e.source }));
                Ok(vec![])
            }
            NOTIFICATION_DISMISS => {
                let id = serde_json::from_str::<serde_json::Value>(&env.data).ok().and_then(|v| v.get("id").and_then(|i| i.as_str()).map(str::to_string)).unwrap_or_else(|| env.data.trim().to_string());
                self.hub.dismissed(&id);
                Ok(vec![])
            }
            _ => Ok(vec![reply(env, NOTIFICATIONS, to_json(&self.hub.history()))]),
        }
    }
}

// ---- the OS request queue (OS-ASK-QUEUE-2) ----

use super::questions::OwnerQuestions as Qs;
use super::requests::{self as rq, Field, FieldOption, OsRequests, Request, RequestPost};

/// `request_post` (a `RequestPost`) -> `request_posted`; `request_list` -> `requests` (the whole queue: composed forms,
/// open owner questions and pending prompts in one list); `request_answer` (`{requestId, values}`) and `request_cancel`
/// -> `request`. A change to a composed request is broadcast as a `request` frame.
pub const REQUEST_POST: &str = "request_post";
pub const REQUEST_POSTED: &str = "request_posted";
pub const REQUEST_LIST: &str = "request_list";
pub const REQUESTS: &str = "requests";
pub const REQUEST_ANSWER: &str = "request_answer";
pub const REQUEST_CANCEL: &str = "request_cancel";
/// `request_get` (`{requestId}`) -> `request`: one composed request's state and answer. An agent session reads only its own.
pub const REQUEST_GET: &str = "request_get";
pub const REQUEST: &str = "request";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestAnswerBody {
    request_id: String,
    #[serde(default)]
    values: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestCancelBody {
    request_id: String,
}

pub struct RequestsUnit {
    requests: Arc<OsRequests>,
    questions: Arc<Qs>,
    prompts: Arc<PendingPrompts>,
    asker_of: AskerOf,
}

impl RequestsUnit {
    pub fn new(requests: Arc<OsRequests>, questions: Arc<Qs>, prompts: Arc<PendingPrompts>, asker_of: AskerOf) -> Self {
        RequestsUnit { requests, questions, prompts, asker_of }
    }

    fn base(id: String, source: &str, session: &str, title: &str, body: String, fields: Vec<Field>, created_at: i64) -> Request {
        Request {
            id,
            source: source.into(),
            session_id: session.into(),
            agent_id: None,
            role: None,
            project_id: None,
            title: title.into(),
            body,
            fields,
            state: rq::OPEN.into(),
            values: Default::default(),
            refs: Default::default(),
            resolved_by: None,
            created_at,
            resolved_at: None,
        }
    }

    /// The whole queue, oldest first. An owner question is a one-`choose` form (id `q:<id>`), a pending prompt an
    /// `approve` or `choose` form (id `p:<id>`); both keep their own stores and their own answer paths.
    fn queue(&self) -> Vec<Request> {
        let mut out: Vec<Request> = self.requests.list().into_iter().filter(|r| r.state == rq::OPEN).collect();
        for q in self.questions.list().into_iter().filter(|q| q.state == "open") {
            let opts = q.options.iter().map(|o| FieldOption { label: o.label.clone(), description: o.description.clone() }).collect();
            let mut fields = vec![Field { name: "answer".into(), label: "Your choice".into(), kind: rq::kinds::CHOOSE.into(), options: opts, required: false, ..Default::default() }];
            fields.push(Field { name: "other".into(), label: "Or your own answer".into(), kind: rq::kinds::TEXT.into(), required: false, ..Default::default() });
            let mut r = Self::base(format!("q:{}", q.id), "question", &q.session_id, "Question", format!("{}\nRecommended: {} ({})", q.question, q.recommended, q.reason), fields, q.created_at);
            (r.agent_id, r.role, r.project_id) = (q.agent_id, q.role, q.project_id);
            out.push(r);
        }
        for p in self.prompts.snapshot() {
            let fields = if p.kind == infantry_protocol::prompts::prompt_kinds::TOOL_APPROVAL {
                let opts = infantry_protocol::prompts::prompt_decisions::ALL.iter().map(|d| FieldOption { label: (*d).into(), description: String::new() }).collect();
                vec![Field { name: "decision".into(), label: "Decision".into(), kind: rq::kinds::APPROVE.into(), options: opts, ..Default::default() }]
            } else {
                let opts = p.options.iter().map(|o| FieldOption { label: o.label.clone(), description: o.description.clone() }).collect();
                vec![Field { name: "answers".into(), label: "Your choice".into(), kind: rq::kinds::CHOOSE.into(), options: opts, multi: p.multi_select, required: false, ..Default::default() }]
            };
            let (title, body) = match (&p.tool, &p.question) {
                (Some(t), _) => (format!("Tool approval: {t}"), p.input.clone().unwrap_or_default()),
                (_, Some(q)) => ("Question".to_string(), q.clone()),
                _ => ("Prompt".to_string(), String::new()),
            };
            out.push(Self::base(format!("p:{}", p.prompt_id), "prompt", &p.session_id, &title, body, fields, p.created_at));
        }
        out.sort_by_key(|r| r.created_at);
        out
    }

    fn answer_old(&self, id: &str, values: &std::collections::BTreeMap<String, serde_json::Value>) -> Result<(), String> {
        let text = |k: &str| values.get(k).and_then(|v| v.as_str()).map(str::to_string).filter(|s| !s.trim().is_empty());
        if let Some(qid) = id.strip_prefix("q:") {
            let a = infantry_protocol::prompts::QuestionAnswer { question_id: qid.into(), answer: text("answer"), other_text: text("other") };
            return self.questions.answer(&a).map(|_| ());
        }
        let pid = id.strip_prefix("p:").unwrap_or(id);
        let answers: Vec<String> = match values.get("answers") {
            Some(serde_json::Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            Some(serde_json::Value::String(s)) => vec![s.clone()],
            _ => vec![],
        };
        let r = PromptResponse { prompt_id: pid.into(), decision: text("decision"), answers, other_text: text("other") };
        self.prompts.respond(&r, "owner").map(|_| ())
    }
}

impl FrameUnit for RequestsUnit {
    fn name(&self) -> &'static str {
        "requests"
    }
    fn frames(&self) -> &'static [&'static str] {
        &[REQUEST_POST, REQUEST_LIST, REQUEST_GET, REQUEST_ANSWER, REQUEST_CANCEL]
    }
    fn handle(&self, env: &Envelope, ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let t = env.r#type.as_str();
        let session = env.session_id.clone().filter(|s| !s.trim().is_empty());
        match t {
            REQUEST_POST => {
                let s = session.ok_or_else(|| Refusal::new(t, "request_post needs the asking session (sessionId)"))?;
                let post: RequestPost = parse(env)?;
                let r = self.requests.post(&(self.asker_of)(&s), &post).map_err(|e| Refusal::new(t, e))?;
                Ok(vec![reply(env, REQUEST_POSTED, json!({ "requestId": r.id, "note": "non-blocking: carry on with other work; the owner's answer arrives as mail in thread request:<id>" }).to_string())])
            }
            // The owner's window lists the daemon's own queue only: a request handed to the host's queue is drawn in the host's window,
            // never twice. An agent session lists its own, wherever they are held.
            REQUEST_LIST => match session.as_deref() {
                Some(sid) => {
                    let mut mine: Vec<Request> = self.queue().into_iter().filter(|r| r.session_id == sid && r.source != "request").collect();
                    mine.extend(self.requests.list_of(sid));
                    mine.sort_by_key(|r| r.created_at);
                    Ok(vec![reply(env, REQUESTS, to_json(&mine))])
                }
                None => Ok(vec![reply(env, REQUESTS, to_json(&self.queue()))]),
            },
            REQUEST_GET => {
                let b: RequestCancelBody = parse(env)?;
                let r = self.requests.get(&b.request_id).ok_or_else(|| Refusal::new(t, format!("no request '{}'", b.request_id)))?;
                let mine = match session.as_deref() {
                    Some(s) => s == r.session_id,
                    None => ctx.owner,
                };
                if !mine {
                    return Err(Refusal::new(t, "that request is not yours"));
                }
                Ok(vec![reply(env, REQUEST, to_json(&r))])
            }
            REQUEST_ANSWER => {
                // Owner-only: the owner's authenticated client, never an agent session's connection.
                if !ctx.owner || session.is_some() {
                    return Err(Refusal::new(t, "only the owner answers a request; an agent cannot"));
                }
                let b: RequestAnswerBody = parse(env)?;
                if b.request_id.starts_with("q:") || b.request_id.starts_with("p:") {
                    self.answer_old(&b.request_id, &b.values).map_err(|e| Refusal::new(t, e))?;
                    return Ok(vec![reply(env, REQUESTS, to_json(&self.queue()))]);
                }
                let r = self.requests.answer(&b.request_id, &b.values, rq::OWNER).map_err(|e| Refusal::new(t, e))?;
                Ok(vec![reply(env, REQUEST, to_json(&r))])
            }
            _ => {
                let b: RequestCancelBody = parse(env)?;
                if session.is_none() && !ctx.owner {
                    return Err(Refusal::new(t, "owner only"));
                }
                let r = self.requests.cancel(&b.request_id, session.as_deref()).map_err(|e| Refusal::new(t, e))?;
                Ok(vec![reply(env, REQUEST, to_json(&r))])
            }
        }
    }
}

#[cfg(test)]
mod request_tests {
    use super::*;
    use crate::notify::questions::{QuestionHost, QuestionLimits};
    use crate::notify::requests::{RequestLimits, SecretSink};
    use infantry_core::db::Db;
    use infantry_core::bus::EventBus;

    struct H;
    impl QuestionHost for H {
        fn notify(&self, _: &str, _: &str, _: &str, _: &str) -> bool {
            true
        }
        fn session_exists(&self, _: &str) -> bool {
            true
        }
    }
    struct K;
    impl SecretSink for K {
        fn store(&self, _: &str, _: Option<&str>, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn only_the_owner_answers_and_the_daemon_stamps_who_asked() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(dir.path().join("u.db")).unwrap());
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 1);
        let requests = Arc::new(OsRequests::new(db.clone(), Arc::new(H), Arc::new(K), RequestLimits::default(), clock.clone()).unwrap());
        let questions = Arc::new(Qs::new(db, Arc::new(H), Arc::new(QuestionLimits::default), clock).unwrap());
        let prompts = Arc::new(PendingPrompts::new(None, Arc::new(|_| None), Arc::new(|_| unimplemented!()), Arc::new(|| 1)));
        let unit = RequestsUnit::new(requests.clone(), questions, prompts, Arc::new(|s: &str| Asker { session_id: s.into(), ..Default::default() }));
        let ctx = |owner| FrameCtx { conn_id: 1, owner, bus: EventBus::new(8) };
        let body = r#"{"title":"T","fields":[{"name":"k","label":"K","kind":"text"}],"sessionId":"forged","poster":"host"}"#;
        let mut post = Envelope::new(REQUEST_POST, body.to_string());
        post.session_id = Some("agent-1".into());
        let out = unit.handle(&post, &ctx(false)).unwrap();
        let id = serde_json::from_str::<serde_json::Value>(&out[0].data).unwrap()["requestId"].as_str().unwrap().to_string();
        // Stamped from the connection's session, the forged body fields are ignored.
        assert_eq!(requests.get(&id).unwrap().session_id, "agent-1");
        let answer = format!(r#"{{"requestId":"{id}","values":{{"k":"v"}}}}"#);
        // An agent session (with or without the owner flag) cannot answer.
        let mut as_agent = Envelope::new(REQUEST_ANSWER, answer.clone());
        as_agent.session_id = Some("agent-1".into());
        assert!(unit.handle(&as_agent, &ctx(true)).is_err());
        assert!(unit.handle(&Envelope::new(REQUEST_ANSWER, answer.clone()), &ctx(false)).is_err());
        assert_eq!(requests.get(&id).unwrap().state, "open");
        // The owner's client can.
        assert!(unit.handle(&Envelope::new(REQUEST_ANSWER, answer), &ctx(true)).is_ok());
        assert_eq!(requests.get(&id).unwrap().state, "answered");
        // `request_get`: the asker reads its own request (with the answer), another session cannot.
        let get = |sess: Option<&str>, owner| {
            let mut e = Envelope::new(REQUEST_GET, format!(r#"{{"requestId":"{id}"}}"#));
            e.session_id = sess.map(Into::into);
            unit.handle(&e, &ctx(owner))
        };
        assert!(get(Some("agent-1"), false).is_ok());
        assert!(get(Some("agent-2"), true).is_err());
        assert!(get(None, false).is_err());
        // Superseded when the session ends.
        requests.orphan_session("agent-1");
    }
}
