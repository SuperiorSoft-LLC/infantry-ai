// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! The OS request queue (OS-ASK-QUEUE-2): an asker (an agent session, later an app) posts a titled form it composes
//! itself, any number of fields, each named and labelled by the asker, from an extensible set of abstract input kinds
//! (`text`, `choose`, `approve`, `hidden`). Nothing here knows what a request is FOR.
//!
//! * Posting never blocks: it returns the id; the owner's answer arrives as mail in thread `request:<id>`.
//! * Who asked is stamped by the daemon from the connection (the session id), never by the poster.
//! * A `hidden` field's typed value goes straight to a [`SecretSink`] (the keystore) under the asker's own namespace.
//!   The asker gets a reference (`secret:<name>`) only; the value is never stored here, mailed, logged or broadcast.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

use infantry_core::db::{Db, DbError};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::questions::{Asker, QuestionHost};

pub const OPEN: &str = "open";
pub const ANSWERED: &str = "answered";
pub const CANCELLED: &str = "cancelled";
pub const SUPERSEDED: &str = "superseded";
pub const OWNER: &str = "owner";

/// The input kinds the window knows how to draw. A new kind is one entry here plus one renderer; the request shape
/// (`kind` is a string) does not change.
pub mod kinds {
    pub const TEXT: &str = "text";
    pub const CHOOSE: &str = "choose";
    pub const APPROVE: &str = "approve";
    pub const HIDDEN: &str = "hidden";
    pub const ALL: [&str; 4] = [TEXT, CHOOSE, APPROVE, HIDDEN];
}

/// Approve decisions when the asker gives no options of its own.
pub const DEFAULT_APPROVE: [&str; 2] = ["allow", "deny"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RequestLimits {
    pub max_open: usize,
    pub max_fields: usize,
    pub max_options: usize,
    pub max_title: usize,
    pub max_body: usize,
    pub max_label: usize,
    pub max_value: usize,
}

impl Default for RequestLimits {
    fn default() -> Self {
        RequestLimits { max_open: 5, max_fields: 12, max_options: 20, max_title: 200, max_body: 4_000, max_label: 200, max_value: 8_000 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FieldOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// Asker-chosen id: letters, digits, `_`; the key of this field's answer.
    pub name: String,
    pub label: String,
    pub kind: String,
    #[serde(default)]
    pub help: String,
    #[serde(default = "yes")]
    pub required: bool,
    #[serde(default)]
    pub options: Vec<FieldOption>,
    /// `choose`: more than one option may be picked.
    #[serde(default)]
    pub multi: bool,
    /// `text`: a larger box.
    #[serde(default)]
    pub multiline: bool,
}

fn yes() -> bool {
    true
}

/// What an asker posts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPost {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub fields: Vec<Field>,
}

/// A stored request. `values` holds the answers of every non-hidden field; `refs` holds a hidden field's keystore
/// reference. There is no place for a hidden value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    /// Where the request came from: `request` (composed), `question` (an owner question) or `prompt` (a pending
    /// prompt). Only `request` rows live in this store; the others are joined into the same list by the frame unit.
    pub source: String,
    pub session_id: String,
    pub agent_id: Option<String>,
    pub role: Option<String>,
    pub project_id: Option<String>,
    pub title: String,
    pub body: String,
    pub fields: Vec<Field>,
    pub state: String,
    pub values: BTreeMap<String, Value>,
    pub refs: BTreeMap<String, String>,
    pub resolved_by: Option<String>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

/// Where a hidden value is written; the daemon backs it with the keystore. The implementation must not log `value`.
pub trait SecretSink: Send + Sync {
    fn store(&self, name: &str, project: Option<&str>, value: &str) -> Result<(), String>;
}

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS os_requests (id TEXT NOT NULL PRIMARY KEY, session_id TEXT NOT NULL, agent_id TEXT, role TEXT, project_id TEXT, \
title TEXT NOT NULL, body TEXT NOT NULL, fields TEXT NOT NULL, state TEXT NOT NULL, vals TEXT NOT NULL, refs TEXT NOT NULL, resolved_by TEXT, created_at INTEGER NOT NULL, resolved_at INTEGER)";
const COLS: &str = "id, session_id, agent_id, role, project_id, title, body, fields, state, vals, refs, resolved_by, created_at, resolved_at";

pub fn thread_of(id: &str) -> String {
    format!("request:{id}")
}

fn row(r: &Row) -> rusqlite::Result<Request> {
    let (fields, vals, refs): (String, String, String) = (r.get(7)?, r.get(9)?, r.get(10)?);
    Ok(Request {
        id: r.get(0)?,
        source: "request".into(),
        session_id: r.get(1)?,
        agent_id: r.get(2)?,
        role: r.get(3)?,
        project_id: r.get(4)?,
        title: r.get(5)?,
        body: r.get(6)?,
        fields: serde_json::from_str(&fields).unwrap_or_default(),
        state: r.get(8)?,
        values: serde_json::from_str(&vals).unwrap_or_default(),
        refs: serde_json::from_str(&refs).unwrap_or_default(),
        resolved_by: r.get(11)?,
        created_at: r.get(12)?,
        resolved_at: r.get(13)?,
    })
}

fn valid_name(n: &str) -> bool {
    let mut c = n.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic()) && n.chars().count() <= 32 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn clip(s: &str) -> String {
    s.chars().take(80).collect()
}

/// The keystore entry a hidden field writes: under the asker's own namespace, never a name the poster picks freely.
pub fn secret_name(asker: &Asker, field: &str) -> String {
    let ns: String = asker.address().to_ascii_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).take(30).collect();
    format!("ask.{ns}.{}", field.to_ascii_lowercase())
}

type Sink = Arc<dyn Fn(&Request) + Send + Sync>;

pub struct OsRequests {
    db: Arc<Db>,
    host: Arc<dyn QuestionHost>,
    secrets: Arc<dyn SecretSink>,
    limits: RequestLimits,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    sink: RwLock<Option<Sink>>,
    lock: Mutex<()>,
}

impl OsRequests {
    pub fn new(db: Arc<Db>, host: Arc<dyn QuestionHost>, secrets: Arc<dyn SecretSink>, limits: RequestLimits, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Result<Self, DbError> {
        db.write(|c| c.execute_batch(SCHEMA))?;
        Ok(OsRequests { db, host, secrets, limits, clock, sink: RwLock::new(None), lock: Mutex::new(()) })
    }

    pub fn set_sink(&self, f: impl Fn(&Request) + Send + Sync + 'static) {
        *self.sink.write().unwrap() = Some(Arc::new(f));
    }

    fn publish(&self, r: &Request) {
        if let Some(s) = self.sink.read().unwrap().clone() {
            s(r);
        }
    }

    /// Oldest first (the window stacks them in the order they arrived).
    pub fn list(&self) -> Vec<Request> {
        self.db.read(|c| c.prepare(&format!("SELECT {COLS} FROM os_requests ORDER BY created_at, id"))?.query_map([], row)?.collect()).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<Request> {
        self.db.read(|c| c.query_row(&format!("SELECT {COLS} FROM os_requests WHERE id = ?1"), [id], row).optional()).ok().flatten()
    }

    fn save(&self, r: &Request, insert: bool) -> Result<(), String> {
        let (fields, vals, refs) = (serde_json::to_string(&r.fields).unwrap_or_default(), serde_json::to_string(&r.values).unwrap_or_default(), serde_json::to_string(&r.refs).unwrap_or_default());
        self.db
            .write(|c| {
                if insert {
                    c.execute(
                        &format!("INSERT INTO os_requests({COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"),
                        params![r.id, r.session_id, r.agent_id, r.role, r.project_id, r.title, r.body, fields, r.state, vals, refs, r.resolved_by, r.created_at, r.resolved_at],
                    )
                } else {
                    c.execute(
                        "UPDATE os_requests SET state = ?1, vals = ?2, refs = ?3, resolved_by = ?4, resolved_at = ?5 WHERE id = ?6",
                        params![r.state, vals, refs, r.resolved_by, r.resolved_at, r.id],
                    )
                }
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn validate_post(&self, p: &RequestPost) -> Result<Vec<Field>, String> {
        let l = self.limits;
        let title = p.title.trim();
        if title.is_empty() {
            return Err("a title is required".into());
        }
        if title.chars().count() > l.max_title || p.body.chars().count() > l.max_body {
            return Err(format!("the title is at most {} and the body at most {} characters", l.max_title, l.max_body));
        }
        if p.fields.is_empty() || p.fields.len() > l.max_fields {
            return Err(format!("a request has 1..{} fields", l.max_fields));
        }
        let mut out: Vec<Field> = Vec::new();
        for f in &p.fields {
            let name = f.name.trim();
            if !valid_name(name) {
                return Err(format!("field name '{}' must be letters, digits and '_', starting with a letter (max 32)", clip(name)));
            }
            if out.iter().any(|o| o.name.eq_ignore_ascii_case(name)) {
                return Err(format!("field '{name}' is given twice"));
            }
            let label = f.label.trim();
            if label.is_empty() || label.chars().count() > l.max_label || f.help.chars().count() > l.max_label * 4 {
                return Err(format!("field '{name}' needs a label of at most {} characters", l.max_label));
            }
            if !kinds::ALL.contains(&f.kind.as_str()) {
                return Err(format!("field '{name}': unknown input kind '{}' (known: {})", clip(&f.kind), kinds::ALL.join(", ")));
            }
            let options: Vec<FieldOption> = f.options.iter().map(|o| FieldOption { label: o.label.trim().into(), description: o.description.trim().into() }).collect();
            if options.len() > l.max_options || options.iter().any(|o| o.label.is_empty()) || options.iter().enumerate().any(|(i, o)| options[..i].iter().any(|p| p.label == o.label)) {
                return Err(format!("field '{name}': options must be unique, non-blank, at most {}", l.max_options));
            }
            if f.kind == kinds::CHOOSE && options.len() < 2 {
                return Err(format!("field '{name}': a choose field needs at least two options"));
            }
            out.push(Field { name: name.into(), label: label.into(), options, ..f.clone() });
        }
        Ok(out)
    }

    /// Posts a request. Never blocks; the answer comes as mail.
    pub fn post(&self, asker: &Asker, p: &RequestPost) -> Result<Request, String> {
        let fields = self.validate_post(p)?;
        let created = {
            let _g = self.lock.lock().unwrap();
            let open = self.list().iter().filter(|r| r.state == OPEN && r.agent_id.as_deref().unwrap_or(&r.session_id) == asker.address()).count();
            if open >= self.limits.max_open {
                return Err(format!("rate limit: you already have {open} open requests for the owner (max {}). Carry on with other work; batch what you need into one form", self.limits.max_open));
            }
            let r = Request {
                id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
                source: "request".into(),
                // Stamped here from the authenticated connection; the payload has no such fields.
                session_id: asker.session_id.clone(),
                agent_id: asker.agent_id.clone(),
                role: asker.role.clone(),
                project_id: asker.project_id.clone(),
                title: p.title.trim().into(),
                body: p.body.trim().into(),
                fields,
                state: OPEN.into(),
                values: BTreeMap::new(),
                refs: BTreeMap::new(),
                resolved_by: None,
                created_at: (self.clock)(),
                resolved_at: None,
            };
            self.save(&r, true)?;
            r
        };
        self.publish(&created);
        Ok(created)
    }

    /// The owner's answer: one value per field. Checked fully before anything is written; hidden values go to the
    /// keystore only after every other field passed.
    pub fn answer(&self, id: &str, values: &BTreeMap<String, Value>, by: &str) -> Result<Request, String> {
        let updated = {
            let _g = self.lock.lock().unwrap();
            let cur = self.get(id.trim()).ok_or_else(|| format!("unknown request '{}'", clip(id)))?;
            if cur.state != OPEN {
                return Err(format!("request '{}' is already {}", cur.id, cur.state));
            }
            if let Some(k) = values.keys().find(|k| !cur.fields.iter().any(|f| &f.name == *k)) {
                return Err(format!("no field '{}' in this request", clip(k)));
            }
            let mut plain: BTreeMap<String, Value> = BTreeMap::new();
            let mut hidden: Vec<(String, String)> = Vec::new();
            for f in &cur.fields {
                let v = values.get(&f.name).filter(|v| !is_blank(v));
                let Some(v) = v else {
                    if f.required {
                        return Err(format!("'{}' is required", f.label));
                    }
                    continue;
                };
                match f.kind.as_str() {
                    kinds::TEXT | kinds::HIDDEN => {
                        let s = v.as_str().ok_or_else(|| format!("'{}' takes text", f.label))?;
                        if s.chars().count() > self.limits.max_value {
                            return Err(format!("'{}' is longer than {} characters", f.label, self.limits.max_value));
                        }
                        if f.kind == kinds::HIDDEN {
                            hidden.push((f.name.clone(), s.to_string()));
                        } else {
                            plain.insert(f.name.clone(), Value::String(s.to_string()));
                        }
                    }
                    kinds::CHOOSE => {
                        let picked: Vec<String> = match v {
                            Value::String(s) => vec![s.clone()],
                            Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                            _ => return Err(format!("'{}' takes an option", f.label)),
                        };
                        if picked.is_empty() || (!f.multi && picked.len() > 1) || picked.iter().any(|p| !f.options.iter().any(|o| &o.label == p)) {
                            return Err(format!("'{}': pick {} of its options", f.label, if f.multi { "some" } else { "one" }));
                        }
                        plain.insert(f.name.clone(), if f.multi { Value::from(picked) } else { Value::String(picked[0].clone()) });
                    }
                    _ => {
                        let s = v.as_str().ok_or_else(|| format!("'{}' takes a decision", f.label))?;
                        let ok = if f.options.is_empty() { DEFAULT_APPROVE.contains(&s) } else { f.options.iter().any(|o| o.label == s) };
                        if !ok {
                            return Err(format!("'{}': unknown decision '{}'", f.label, clip(s)));
                        }
                        plain.insert(f.name.clone(), Value::String(s.to_string()));
                    }
                }
            }
            let asker = Asker { session_id: cur.session_id.clone(), agent_id: cur.agent_id.clone(), role: cur.role.clone(), project_id: cur.project_id.clone() };
            let project = cur.project_id.as_deref().filter(|p| infantry_vault_name_ok(p));
            let mut refs = BTreeMap::new();
            for (name, value) in &hidden {
                let entry = secret_name(&asker, name);
                self.secrets.store(&entry, project, value).map_err(|e| format!("could not store '{name}': {e}"))?;
                refs.insert(name.clone(), format!("secret:{entry}"));
            }
            let upd = Request { state: ANSWERED.into(), values: plain, refs, resolved_by: Some(by.into()), resolved_at: Some((self.clock)()), ..cur };
            self.save(&upd, false)?;
            upd
        };
        self.publish(&updated);
        self.mail(&updated, answer_mail(&updated));
        Ok(updated)
    }

    /// Withdraws an open request: the owner (`by_session` None; the asker is told) or the asking session.
    pub fn cancel(&self, id: &str, by_session: Option<&str>) -> Result<Request, String> {
        let updated = {
            let _g = self.lock.lock().unwrap();
            let cur = self.get(id.trim()).ok_or_else(|| format!("unknown request '{}'", clip(id)))?;
            if by_session.is_some_and(|s| s != cur.session_id) {
                return Err(format!("only the owner or the asking session can cancel request '{}'", cur.id));
            }
            if cur.state != OPEN {
                return Err(format!("request '{}' is already {}", cur.id, cur.state));
            }
            let upd = Request { state: CANCELLED.into(), resolved_by: Some(if by_session.is_none() { OWNER } else { "asker" }.into()), resolved_at: Some((self.clock)()), ..cur };
            self.save(&upd, false)?;
            upd
        };
        self.publish(&updated);
        if by_session.is_none() {
            self.mail(&updated, (format!("Request {} cancelled by the owner", updated.id), format!("Request {} ({}): the owner cancelled it; no answer is coming. Carry on with your own judgment.", updated.id, updated.title)));
        }
        Ok(updated)
    }

    /// A session ended: its open requests are superseded (no mail, nobody is there).
    pub fn orphan_session(&self, session: &str) -> Vec<Request> {
        let closed: Vec<Request> = {
            let _g = self.lock.lock().unwrap();
            self.list()
                .into_iter()
                .filter(|r| r.state == OPEN && r.session_id == session)
                .map(|r| {
                    let u = Request { state: SUPERSEDED.into(), resolved_at: Some((self.clock)()), ..r };
                    let _ = self.save(&u, false);
                    u
                })
                .collect()
        };
        closed.iter().for_each(|r| self.publish(r));
        closed
    }

    fn mail(&self, r: &Request, (subject, body): (String, String)) {
        let thread = thread_of(&r.id);
        if !self.host.notify(&r.session_id, &subject, &format!("{body}\n(thread {thread})"), &thread) {
            eprintln!("[infantry] request {} mail not delivered (the asking session is gone)", r.id);
        }
    }
}

fn is_blank(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn infantry_vault_name_ok(p: &str) -> bool {
    !p.is_empty() && p.len() <= 80 && p.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The mail that tells the asker the answer. A hidden field is named with its reference and nothing else.
pub fn answer_mail(r: &Request) -> (String, String) {
    let mut body = format!("Request {}: {}\nAnswered by the owner.\n", r.id, r.title);
    for f in &r.fields {
        if let Some(reference) = r.refs.get(&f.name) {
            body.push_str(&format!("- {}: stored, reference {reference} (the value is not shown to you; use it through the secret reference)\n", f.label));
        } else if let Some(v) = r.values.get(&f.name) {
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "),
                other => other.to_string(),
            };
            body.push_str(&format!("- {}: {text}\n", f.label));
        } else {
            body.push_str(&format!("- {}: (left empty)\n", f.label));
        }
    }
    body.push_str("Carry on; no reply is needed.");
    (format!("Answer to request {}: {}", r.id, r.title.chars().take(80).collect::<String>()), body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    #[derive(Default)]
    struct Host(Mutex<Vec<(String, String, String)>>);
    impl QuestionHost for Host {
        fn notify(&self, s: &str, subject: &str, body: &str, _t: &str) -> bool {
            self.0.lock().unwrap().push((s.into(), subject.into(), body.into()));
            true
        }
        fn session_exists(&self, _s: &str) -> bool {
            true
        }
    }
    #[derive(Default)]
    struct Keys(Mutex<Vec<(String, Option<String>, String)>>);
    impl SecretSink for Keys {
        fn store(&self, name: &str, project: Option<&str>, value: &str) -> Result<(), String> {
            self.0.lock().unwrap().push((name.into(), project.map(str::to_string), value.into()));
            Ok(())
        }
    }

    fn field(name: &str, kind: &str) -> Field {
        Field { name: name.into(), label: format!("The {name}"), kind: kind.into(), required: true, ..Default::default() }
    }

    fn rig() -> (OsRequests, Arc<Host>, Arc<Keys>, Arc<Mutex<Vec<String>>>) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(dir.path().join("r.db")).unwrap());
        std::mem::forget(dir);
        let (host, keys) = (Arc::new(Host::default()), Arc::new(Keys::default()));
        let t = Arc::new(AtomicI64::new(1));
        let rs = OsRequests::new(db, host.clone(), keys.clone(), RequestLimits::default(), Arc::new(move || t.fetch_add(1, Ordering::SeqCst))).unwrap();
        let frames = Arc::new(Mutex::new(Vec::new()));
        let f = frames.clone();
        rs.set_sink(move |r| f.lock().unwrap().push(serde_json::to_string(r).unwrap()));
        (rs, host, keys, frames)
    }

    fn form() -> RequestPost {
        RequestPost {
            title: "Need access".into(),
            body: "To finish the job".into(),
            fields: vec![
                field("who", "text"),
                Field { options: vec![FieldOption { label: "prod".into(), description: String::new() }, FieldOption { label: "stage".into(), description: String::new() }], ..field("where", "choose") },
                field("go", "approve"),
                field("token", "hidden"),
            ],
        }
    }

    fn vals(v: &[(&str, &str)]) -> BTreeMap<String, Value> {
        v.iter().map(|(k, s)| (k.to_string(), Value::String(s.to_string()))).collect()
    }

    #[test]
    fn composed_form_is_stored_stamped_and_validated() {
        let (rs, _h, _k, _f) = rig();
        let asker = Asker { session_id: "s1".into(), agent_id: Some("a1".into()), role: Some("dev".into()), project_id: Some("p1".into()) };
        let r = rs.post(&asker, &form()).unwrap();
        assert_eq!((r.session_id.as_str(), r.agent_id.as_deref(), r.state.as_str()), ("s1", Some("a1"), OPEN));
        assert_eq!(rs.list().len(), 1);
        assert_eq!(rs.get(&r.id).unwrap().fields.len(), 4);
        let mut bad = form();
        bad.fields[0].kind = "teleport".into();
        assert!(rs.post(&asker, &bad).unwrap_err().contains("unknown input kind"));
        let mut dup = form();
        dup.fields.push(field("WHO", "text"));
        assert!(rs.post(&asker, &dup).unwrap_err().contains("twice"));
        let mut one = form();
        one.fields[1].options.truncate(1);
        assert!(rs.post(&asker, &one).unwrap_err().contains("two options"));
    }

    #[test]
    fn hidden_value_goes_to_the_keystore_and_nowhere_else() {
        let (rs, host, keys, frames) = rig();
        let asker = Asker { session_id: "s1".into(), project_id: Some("p1".into()), ..Default::default() };
        let r = rs.post(&asker, &form()).unwrap();
        let secret = "hunter2-SENTINEL";
        let a = rs.answer(&r.id, &vals(&[("who", "me"), ("where", "stage"), ("go", "allow"), ("token", secret)]), OWNER).unwrap();
        // The keystore got it once, under the asker's own namespace.
        let stored = keys.0.lock().unwrap().clone();
        assert_eq!(stored, vec![("ask.s1.token".to_string(), Some("p1".to_string()), secret.to_string())]);
        assert_eq!(a.refs.get("token").map(String::as_str), Some("secret:ask.s1.token"));
        // No echo: the stored row, the returned request, every broadcast frame and the mail.
        let row_json = serde_json::to_string(&rs.get(&r.id).unwrap()).unwrap();
        let raw_row: String = rs.db.read(|c| c.query_row("SELECT fields || vals || refs || title || body FROM os_requests", [], |x| x.get(0))).unwrap();
        let mails = host.0.lock().unwrap().iter().map(|m| format!("{}{}", m.1, m.2)).collect::<String>();
        let all = format!("{row_json}{raw_row}{}{mails}{}", serde_json::to_string(&a).unwrap(), frames.lock().unwrap().join(""));
        assert!(!all.contains(secret), "the hidden value leaked");
        assert!(mails.contains("secret:ask.s1.token") && mails.contains("stage"));
    }

    #[test]
    fn answer_is_checked_before_anything_is_stored() {
        let (rs, _h, keys, _f) = rig();
        let r = rs.post(&Asker { session_id: "s1".into(), ..Default::default() }, &form()).unwrap();
        let e = rs.answer(&r.id, &vals(&[("who", "me"), ("where", "moon"), ("go", "allow"), ("token", "x")]), OWNER).unwrap_err();
        assert!(e.contains("options"), "{e}");
        let e = rs.answer(&r.id, &vals(&[("who", "me"), ("where", "prod"), ("go", "allow")]), OWNER).unwrap_err();
        assert!(e.contains("required"), "{e}");
        assert!(keys.0.lock().unwrap().is_empty());
        assert_eq!(rs.get(&r.id).unwrap().state, OPEN);
        assert!(rs.answer(&r.id, &vals(&[("nope", "1")]), OWNER).unwrap_err().contains("no field"));
    }

    #[test]
    fn cancel_orphan_and_limits() {
        let (rs, host, _k, _f) = rig();
        let asker = Asker { session_id: "s1".into(), ..Default::default() };
        let r = rs.post(&asker, &form()).unwrap();
        assert!(rs.cancel(&r.id, Some("other")).is_err());
        assert_eq!(rs.cancel(&r.id, None).unwrap().state, CANCELLED);
        assert_eq!(host.0.lock().unwrap().len(), 1);
        for _ in 0..5 {
            rs.post(&asker, &form()).unwrap();
        }
        assert!(rs.post(&asker, &form()).unwrap_err().contains("rate limit"));
        assert_eq!(rs.orphan_session("s1").len(), 5);
        assert!(rs.list().iter().all(|r| r.state != OPEN));
    }
}
