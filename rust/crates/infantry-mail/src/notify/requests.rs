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
    /// How often a request handed to the host's queue is looked at for an answer (ms).
    pub forward_poll_ms: u64,
}

impl Default for RequestLimits {
    fn default() -> Self {
        RequestLimits { max_open: 5, max_fields: 12, max_options: 20, max_title: 200, max_body: 4_000, max_label: 200, max_value: 8_000, forward_poll_ms: 2_000 }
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
    /// A field posted without `required` is optional (the owner's Send bug: it used to default to required).
    #[serde(default)]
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

/// OS-ASK-QUEUE-6: a queue the host (the OS this daemon runs inside) offers. A call is a host capability (`ask.post`, `ask.get`,
/// `ask.list`, `ask.cancel`) and its JSON arguments. The daemon never names the host here: the composition root hands one in.
pub trait HostQueue: Send + Sync {
    fn call(&self, cmd: &str, args: &Value) -> Result<Value, HostError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct HostError {
    pub code: String,
    pub message: String,
}

impl HostError {
    /// The host does not offer the queue (an older host, no connection, not an app of it): the daemon's own queue is used.
    pub fn not_offered(&self) -> bool {
        matches!(self.code.as_str(), "unknown" | "transport" | "auth" | "origin")
    }
}

const SCHEMA_FWD: &str = "CREATE TABLE IF NOT EXISTS os_forwarded (id TEXT NOT NULL PRIMARY KEY, session_id TEXT NOT NULL, agent_key TEXT NOT NULL, req TEXT NOT NULL, delivered INTEGER NOT NULL DEFAULT 0)";

/// The id the host knows an agent by: letters, digits and `_` only, derived from the daemon's own address of the asker.
pub fn agent_key(asker: &Asker) -> String {
    asker.address().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).take(64).collect()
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
    host_queue: RwLock<Option<Arc<dyn HostQueue>>>,
    fwd_lock: Mutex<()>,
}

impl OsRequests {
    pub fn new(db: Arc<Db>, host: Arc<dyn QuestionHost>, secrets: Arc<dyn SecretSink>, limits: RequestLimits, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Result<Self, DbError> {
        db.write(|c| c.execute_batch(SCHEMA))?;
        db.write(|c| c.execute_batch(SCHEMA_FWD))?;
        Ok(OsRequests { db, host, secrets, limits, clock, sink: RwLock::new(None), lock: Mutex::new(()), host_queue: RwLock::new(None), fwd_lock: Mutex::new(()) })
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
        if let Some(r) = self.forwarded_get(id.trim()) {
            return Some(r);
        }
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
        if let Some(r) = self.forward_post(asker, p, &fields)? {
            return Ok(r);
        }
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
        if let Some(r) = self.forwarded_cancel(id.trim(), by_session)? {
            return Ok(r);
        }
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
        self.forwarded_orphan(session);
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

    // ---- OS-ASK-QUEUE-6: requests handed to the host's queue ----

    /// The host's queue is offered to this daemon (set once at composition; None outside a host: the daemon's own queue).
    pub fn set_host_queue(&self, q: Arc<dyn HostQueue>) {
        *self.host_queue.write().unwrap() = Some(q);
    }

    fn host_queue(&self) -> Option<Arc<dyn HostQueue>> {
        self.host_queue.read().unwrap().clone()
    }

    fn fwd_save(&self, r: &Request, agent: &str, delivered: bool, insert: bool) -> Result<(), String> {
        let blob = serde_json::to_string(r).map_err(|e| e.to_string())?;
        self.db
            .write(|c| {
                if insert {
                    c.execute("INSERT INTO os_forwarded(id, session_id, agent_key, req, delivered) VALUES (?1, ?2, ?3, ?4, ?5)", params![r.id, r.session_id, agent, blob, delivered as i64])
                } else {
                    c.execute("UPDATE os_forwarded SET req = ?1, delivered = ?2 WHERE id = ?3", params![blob, delivered as i64, r.id])
                }
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn fwd_row(&self, id: &str) -> Option<(Request, String, bool)> {
        self.db
            .read(|c| c.query_row("SELECT req, agent_key, delivered FROM os_forwarded WHERE id = ?1", [id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0))).optional())
            .ok()
            .flatten()
            .and_then(|(b, a, d)| serde_json::from_str(&b).ok().map(|r| (r, a, d)))
    }

    fn fwd_rows(&self) -> Vec<(Request, String, bool)> {
        self.db
            .read(|c| c.prepare("SELECT req, agent_key, delivered FROM os_forwarded")?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0)))?.collect::<Result<Vec<_>, _>>())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(b, a, d)| serde_json::from_str(&b).ok().map(|r| (r, a, d)))
            .collect()
    }

    /// The form as the host's `ask.post` takes it: the same fields, a hidden one kept in the host's keystore under a name in the
    /// asker's own namespace, and `onBehalf` stamped here from the session (the poster's own words are never read for it).
    fn host_post_args(&self, asker: &Asker, p: &RequestPost, fields: &[Field]) -> Value {
        let fields: Vec<Value> = fields
            .iter()
            .map(|f| {
                let mut v = serde_json::to_value(f).unwrap_or(Value::Null);
                if f.kind == kinds::HIDDEN {
                    v["keep"] = Value::String("save".into());
                    v["store"] = Value::String(secret_name(asker, &f.name));
                }
                v
            })
            .collect();
        let name = asker.role.clone().unwrap_or_else(|| "agent".into());
        serde_json::json!({ "title": p.title.trim(), "body": p.body.trim(), "fields": fields, "onBehalf": { "id": agent_key(asker), "name": clip(&name) } })
    }

    /// `Ok(Some)`: the host took it, nothing is stored in the daemon's own queue (one pop-up, in the host's window). `Ok(None)`:
    /// the host does not offer a queue, post to the daemon's own. `Err`: the host refused (a limit, a bad form): no fallback.
    fn forward_post(&self, asker: &Asker, p: &RequestPost, fields: &[Field]) -> Result<Option<Request>, String> {
        let Some(q) = self.host_queue() else { return Ok(None) };
        let out = match q.call("ask.post", &self.host_post_args(asker, p, fields)) {
            Ok(v) => v,
            Err(e) if e.not_offered() => return Ok(None),
            Err(e) => return Err(e.message),
        };
        let id = out.get("id").and_then(Value::as_str).ok_or("the host's queue gave no request id")?.to_string();
        let r = Request {
            id,
            source: "request".into(),
            session_id: asker.session_id.clone(),
            agent_id: asker.agent_id.clone(),
            role: asker.role.clone(),
            project_id: asker.project_id.clone(),
            title: p.title.trim().into(),
            body: p.body.trim().into(),
            fields: fields.to_vec(),
            state: OPEN.into(),
            values: BTreeMap::new(),
            refs: BTreeMap::new(),
            resolved_by: None,
            created_at: (self.clock)(),
            resolved_at: None,
        };
        self.fwd_save(&r, &agent_key(asker), false, true)?;
        Ok(Some(r))
    }

    /// Reads the host's outcome of one forwarded request. On a first sight of an end state the asker is mailed, once.
    fn forwarded_sync(&self, id: &str) -> Option<Request> {
        let _g = self.fwd_lock.lock().unwrap();
        let (cur, agent, delivered) = self.fwd_row(id)?;
        if delivered || cur.state != OPEN {
            return Some(cur);
        }
        let q = self.host_queue()?;
        let state = match q.call("ask.get", &serde_json::json!({ "id": id, "agent": agent })) {
            Ok(o) => o,
            Err(e) if e.code == "gone" => serde_json::json!({ "state": SUPERSEDED }),
            Err(_) => return Some(cur),
        };
        let st = state.get("state").and_then(Value::as_str).unwrap_or(OPEN).to_string();
        if st == OPEN {
            return Some(cur);
        }
        let map = |k: &str| state.get(k).and_then(Value::as_object).cloned().unwrap_or_default();
        let upd = Request {
            state: st.clone(),
            values: map("values").into_iter().collect(),
            refs: map("refs").into_iter().filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string()))).collect(),
            resolved_by: Some(OWNER.into()),
            resolved_at: Some((self.clock)()),
            ..cur
        };
        let _ = self.fwd_save(&upd, &agent, true, false);
        let mail = match st.as_str() {
            ANSWERED => answer_mail(&upd),
            SUPERSEDED => (format!("Request {} lost", upd.id), format!("Request {} ({}): it is no longer in the owner's queue (the host restarted); no answer is coming. Ask again if you still need it.", upd.id, upd.title)),
            _ => (format!("Request {} {st}", upd.id), format!("Request {} ({}): the owner {st} it; no answer is coming. Carry on with your own judgment.", upd.id, upd.title)),
        };
        self.mail(&upd, mail);
        Some(upd)
    }

    fn forwarded_get(&self, id: &str) -> Option<Request> {
        self.fwd_row(id)?;
        self.forwarded_sync(id)
    }

    /// The asking session withdraws its forwarded request at the host. The owner answers or declines it in the host's window.
    fn forwarded_cancel(&self, id: &str, by_session: Option<&str>) -> Result<Option<Request>, String> {
        let Some((cur, agent, _)) = self.fwd_row(id) else { return Ok(None) };
        let Some(s) = by_session else { return Err(format!("request '{}' is in the host's window: answer or decline it there", cur.id)) };
        if s != cur.session_id {
            return Err(format!("only the owner or the asking session can cancel request '{}'", cur.id));
        }
        let cur = self.forwarded_sync(id).unwrap_or(cur);
        if cur.state != OPEN {
            return Err(format!("request '{}' is already {}", cur.id, cur.state));
        }
        if let Some(q) = self.host_queue() {
            let _ = q.call("ask.cancel", &serde_json::json!({ "id": id, "agent": agent }));
        }
        let _g = self.fwd_lock.lock().unwrap();
        let upd = Request { state: CANCELLED.into(), resolved_by: Some("asker".into()), resolved_at: Some((self.clock)()), ..cur };
        self.fwd_save(&upd, &agent, true, false)?;
        Ok(Some(upd))
    }

    /// A session ended: its forwarded open requests are withdrawn at the host (no mail, nobody is there).
    fn forwarded_orphan(&self, session: &str) {
        for (r, agent, delivered) in self.fwd_rows() {
            if r.session_id != session || delivered || r.state != OPEN {
                continue;
            }
            if let Some(q) = self.host_queue() {
                let _ = q.call("ask.cancel", &serde_json::json!({ "id": r.id, "agent": agent }));
            }
            let _g = self.fwd_lock.lock().unwrap();
            let upd = Request { state: SUPERSEDED.into(), resolved_at: Some((self.clock)()), ..r };
            let _ = self.fwd_save(&upd, &agent, true, false);
        }
    }

    /// Looks at every forwarded request still open and mails the answer of any that has ended. The daemon calls it on a timer.
    pub fn poll_forwarded(&self) {
        for (r, _, delivered) in self.fwd_rows() {
            if !delivered && r.state == OPEN {
                self.forwarded_sync(&r.id);
            }
        }
    }

    /// One session's own requests, newest last: its rows in the daemon's queue and those handed to the host's.
    pub fn list_of(&self, session: &str) -> Vec<Request> {
        let mut rows: Vec<Request> = self.list().into_iter().filter(|r| r.session_id == session).collect();
        rows.extend(self.fwd_rows().into_iter().map(|(r, _, _)| r).filter(|r| r.session_id == session));
        rows.sort_by_key(|r| r.created_at);
        rows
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
    fn a_field_posted_without_required_is_optional() {
        let f: Field = serde_json::from_str(r#"{"name":"x","label":"X (optional)","kind":"text"}"#).unwrap();
        assert!(!f.required, "no `required` key means optional");
        let f: Field = serde_json::from_str(r#"{"name":"x","label":"X","kind":"text","required":true}"#).unwrap();
        assert!(f.required);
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

    // ---- OS-ASK-QUEUE-6: forwarding to the host's queue ----

    /// A fake host queue: records every call, answers `ask.post` with an id, `ask.get` with what the test set.
    #[derive(Default)]
    struct FakeHost {
        calls: Mutex<Vec<(String, Value)>>,
        fail: Mutex<Option<HostError>>,
        outcome: Mutex<Value>,
    }
    impl HostQueue for FakeHost {
        fn call(&self, cmd: &str, args: &Value) -> Result<Value, HostError> {
            self.calls.lock().unwrap().push((cmd.into(), args.clone()));
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(e);
            }
            Ok(match cmd {
                "ask.post" => serde_json::json!({ "id": format!("os-{}", self.calls.lock().unwrap().iter().filter(|c| c.0 == "ask.post").count()) }),
                "ask.get" => self.outcome.lock().unwrap().clone(),
                _ => serde_json::json!({}),
            })
        }
    }

    fn forwarding() -> (OsRequests, Arc<Host>, Arc<FakeHost>) {
        let (rs, host, _k, _f) = rig();
        let fake = Arc::new(FakeHost::default());
        *fake.outcome.lock().unwrap() = serde_json::json!({ "state": "open" });
        rs.set_host_queue(fake.clone());
        (rs, host, fake)
    }

    fn asker() -> Asker {
        Asker { session_id: "s-1".into(), agent_id: Some("agent-7".into()), role: Some("dev".into()), project_id: Some("p1".into()) }
    }

    #[test]
    fn a_forwarded_request_is_stamped_from_the_session_stored_nowhere_else_and_its_answer_is_mailed_once() {
        let (rs, host, fake) = forwarding();
        let r = rs.post(&asker(), &form()).unwrap();
        assert_eq!(r.id, "os-1");
        // One pop-up: nothing in the daemon's own queue (the owner window lists it).
        assert!(rs.list().is_empty());
        let calls = fake.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "ask.post");
        // `onBehalf` comes from the session; the agent's form has no way to set it.
        assert_eq!(calls[0].1["onBehalf"]["id"], "agent_7");
        assert_eq!(calls[0].1["onBehalf"]["name"], "dev");
        let token = calls[0].1["fields"].as_array().unwrap().iter().find(|f| f["name"] == "token").unwrap().clone();
        assert_eq!(token["keep"], "save");
        assert_eq!(token["store"], secret_name(&asker(), "token"));
        // Still open: no mail.
        assert_eq!(rs.get("os-1").unwrap().state, OPEN);
        assert!(host.0.lock().unwrap().is_empty());
        // The owner answers in the OS window.
        *fake.outcome.lock().unwrap() = serde_json::json!({ "state": "answered", "values": { "who": "me", "go": "allow" }, "refs": { "token": "saved:ask.x.token" } });
        let got = rs.get("os-1").unwrap();
        assert_eq!((got.state.as_str(), got.values["who"].as_str().unwrap()), (ANSWERED, "me"));
        assert_eq!(got.refs["token"], "saved:ask.x.token");
        rs.poll_forwarded();
        rs.get("os-1");
        let mails = host.0.lock().unwrap().clone();
        assert_eq!(mails.len(), 1, "the answer reaches the asking session exactly once");
        assert_eq!(mails[0].0, "s-1");
        assert!(mails[0].2.contains("saved:ask.x.token") && mails[0].2.contains("The who: me"));
        assert_eq!(fake.calls.lock().unwrap().iter().filter(|c| c.0 == "ask.get").count(), 2, "an ended request is not asked about again");
    }

    #[test]
    fn a_host_without_the_queue_falls_back_to_the_daemons_own_but_a_refusal_does_not() {
        for code in ["unknown", "transport", "auth"] {
            let (rs, _h, fake) = forwarding();
            *fake.fail.lock().unwrap() = Some(HostError { code: code.into(), message: "no".into() });
            let r = rs.post(&asker(), &form()).unwrap();
            assert_ne!(r.id, "os-1");
            assert_eq!(rs.list().len(), 1, "{code}: posted to the daemon's own queue");
        }
        let (rs, _h, fake) = forwarding();
        *fake.fail.lock().unwrap() = Some(HostError { code: "too_many".into(), message: "you have 5 open".into() });
        assert_eq!(rs.post(&asker(), &form()).unwrap_err(), "you have 5 open");
        assert!(rs.list().is_empty(), "a refusal is told to the agent, not posted twice");
        // No host at all: today's queue, nothing changes.
        let (rs, _h, _k, _f) = rig();
        assert!(rs.post(&asker(), &form()).is_ok());
        assert_eq!(rs.list().len(), 1);
    }

    #[test]
    fn the_asker_cancels_its_forwarded_request_only_and_an_ended_session_withdraws_it() {
        let (rs, host, fake) = forwarding();
        rs.post(&asker(), &form()).unwrap();
        assert!(rs.cancel("os-1", Some("other-session")).is_err());
        assert!(rs.cancel("os-1", None).unwrap_err().contains("window"), "the owner answers or declines in the OS window");
        assert_eq!(rs.cancel("os-1", Some("s-1")).unwrap().state, CANCELLED);
        let cancel = fake.calls.lock().unwrap().iter().find(|c| c.0 == "ask.cancel").cloned().unwrap();
        assert_eq!(cancel.1["agent"], "agent_7");
        assert!(rs.cancel("os-1", Some("s-1")).is_err(), "already cancelled");
        assert!(host.0.lock().unwrap().is_empty());
        // A second request, then the session ends.
        let r2 = rs.post(&asker(), &form()).unwrap();
        rs.orphan_session("s-1");
        assert_eq!(rs.get(&r2.id).unwrap().state, SUPERSEDED);
        assert_eq!(fake.calls.lock().unwrap().iter().filter(|c| c.0 == "ask.cancel").count(), 2, "the ended session's request was withdrawn at the host");
        assert_eq!(rs.list_of("s-1").len(), 2);
        assert!(rs.list_of("s-2").is_empty());
    }

    #[test]
    fn a_request_the_os_no_longer_has_is_told_to_the_asker() {
        let (rs, host, fake) = forwarding();
        rs.post(&asker(), &form()).unwrap();
        *fake.fail.lock().unwrap() = Some(HostError { code: "gone".into(), message: "no such request".into() });
        assert_eq!(rs.get("os-1").unwrap().state, SUPERSEDED);
        assert_eq!(host.0.lock().unwrap().len(), 1);
    }
}
