// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! `config_get` / `config_set`: the settings the installed plugins declare (module.json `daemon.config`, the grouped
//! `{node, fields:[...]}` shape; a flat `{key, ...}` entry becomes a one-field card of its module). The Settings dialog
//! draws `config_schema` (the cards) and `config_values` (the overrides) and writes one key with `config_set`.
//! A value is the app-scope row of `settings_get` / `settings_set` (the SAME row, so the two doors agree); a declared key
//! with no row resolves to its declared default. Core names no plugin: the cards are whatever the manifests declare.
use std::path::PathBuf;

use infantry_core::frames::{Envelope, FrameCtx, FrameUnit, Refusal};
use infantry_protocol::frames as f;
use serde_json::{json, Value};

use super::host_frames::scan_modules;
use super::settings::SettingsUnit;

pub struct ConfigUnit {
    pub settings: SettingsUnit,
    pub plugins_dir: Option<PathBuf>,
}

/// The cards every module declares, in module order.
pub(super) fn declarations(plugins_dir: &Option<PathBuf>) -> Vec<Value> {
    let mut out = vec![];
    for m in scan_modules(plugins_dir) {
        let Some(list) = m.manifest.pointer("/daemon/config").and_then(Value::as_array) else { continue };
        for c in list {
            if c.get("fields").and_then(Value::as_array).is_some() {
                out.push(c.clone());
            } else if c.get("key").is_some() {
                out.push(json!({"node": m.id, "group": m.id, "title": m.id, "fields": [c]}));
            }
        }
    }
    out
}

fn field<'a>(cards: &'a [Value], node: &str, key: &str) -> Option<&'a Value> {
    cards
        .iter()
        .filter(|c| c.get("node").and_then(Value::as_str) == Some(node))
        .flat_map(|c| c.get("fields").and_then(Value::as_array).into_iter().flatten())
        .find(|fl| fl.get("key").and_then(Value::as_str) == Some(key))
}

/// The value to store for `raw` under the declared `field`, or why it is refused.
fn checked(fl: &Value, raw: &Value) -> Result<Value, String> {
    if fl.get("type").and_then(Value::as_str) != Some("number") {
        return Ok(raw.clone());
    }
    let key = fl["key"].as_str().unwrap_or("value");
    let n = match raw {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
    .ok_or_else(|| format!("{key} must be a number"))?;
    if let Some(b) = fl.get("min").and_then(Value::as_f64).filter(|b| n < *b) {
        return Err(format!("{key} must be at least {b}"));
    }
    if let Some(b) = fl.get("max").and_then(Value::as_f64).filter(|b| n > *b) {
        return Err(format!("{key} must be at most {b}"));
    }
    Ok(if n.fract() == 0.0 && n.abs() < 9e15 { json!(n as i64) } else { json!(n) })
}

/// The value `raw` is stored as when some plugin declares `key` (any card), or why it is refused. An undeclared key
/// passes unchanged. Every write route (`config_set`, `settings_set`) checks through here, so they share one range.
pub fn declared_value(plugins_dir: &Option<PathBuf>, key: &str, raw: &Value) -> Result<Value, String> {
    let cards = declarations(plugins_dir);
    let fl = cards
        .iter()
        .flat_map(|c| c.get("fields").and_then(Value::as_array).into_iter().flatten())
        .find(|fl| fl.get("key").and_then(Value::as_str) == Some(key));
    match fl {
        Some(fl) if !raw.is_null() => checked(fl, raw),
        _ => Ok(raw.clone()),
    }
}

/// The node of the first card that declares `key`.
fn node_of(cards: &[Value], key: &str) -> Option<String> {
    cards
        .iter()
        .find(|c| c.get("fields").and_then(Value::as_array).into_iter().flatten().any(|fl| fl.get("key").and_then(Value::as_str) == Some(key)))
        .and_then(|c| c.get("node").and_then(Value::as_str).map(str::to_string))
}

/// The `scope` the first field declaring `key` names, if any.
fn declared_scope(cards: &[Value], key: &str) -> Option<String> {
    cards
        .iter()
        .flat_map(|c| c.get("fields").and_then(Value::as_array).into_iter().flatten())
        .find(|fl| fl.get("key").and_then(Value::as_str) == Some(key))
        .and_then(|fl| fl.get("scope").and_then(Value::as_str).map(str::to_string))
}

/// `settings_get` / `settings_set` with the declared range applied to every write (any scope).
pub struct CheckedSettingsUnit {
    pub settings: SettingsUnit,
    pub plugins_dir: Option<PathBuf>,
}

impl FrameUnit for CheckedSettingsUnit {
    fn name(&self) -> &'static str {
        self.settings.name()
    }
    fn frames(&self) -> &'static [&'static str] {
        self.settings.frames()
    }
    fn handle(&self, env: &Envelope, ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        if env.r#type == super::settings::SETTINGS_SET {
            if let Ok(mut d) = serde_json::from_str::<Value>(&env.data) {
                if let (Some(key), Some(v)) = (d.get("key").and_then(Value::as_str).map(|k| k.trim().to_string()), d.get("value").cloned()) {
                    let ty = super::settings::SETTINGS_SET;
                    if let Some(why) = super::settings::owner_refusal(&key, ctx.owner) {
                        return Err(Refusal::new(ty, why));
                    }
                    if let Some(why) = super::settings::settings_set_refusal(&d) {
                        return Err(Refusal::new(ty, why));
                    }
                    let cards = declarations(&self.plugins_dir);
                    let scope = d.get("scope").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or("app").to_string();
                    if let Some(why) = super::settings::scope_refusal(&key, &scope, declared_scope(&cards, &key).as_deref()) {
                        return Err(Refusal::new(ty, why));
                    }
                    let v = declared_value(&self.plugins_dir, &key, &v).map_err(|e| Refusal::new(ty, e))?;
                    d["value"] = v;
                    // The card that declares the key, so an open Settings dialog updates its row (SETTINGS-EVENT-1).
                    let node = node_of(&cards, &key).unwrap_or_default();
                    self.settings.write(&key, d.get("value"), &d, ctx, &node).map_err(|e| Refusal::new(ty, e))?;
                    // The answer is the resolved value (and its explain text), exactly as a get of the key answers.
                    let mut e = env.clone();
                    e.r#type = super::settings::SETTINGS_GET.into();
                    return self.settings.handle(&e, ctx);
                }
            }
        }
        self.settings.handle(env, ctx)
    }
}

impl ConfigUnit {
    fn rows(&self, cards: &[Value]) -> Vec<Value> {
        let mut rows = vec![];
        for c in cards {
            let node = c.get("node").and_then(Value::as_str).unwrap_or("");
            for fl in c.get("fields").and_then(Value::as_array).into_iter().flatten() {
                let Some(key) = fl.get("key").and_then(Value::as_str) else { continue };
                if let Some(v) = self.settings.app(key) {
                    rows.push(json!({"nodeId": node, "key": key, "value": v}));
                }
            }
        }
        rows
    }
}

impl FrameUnit for ConfigUnit {
    fn name(&self) -> &'static str {
        "config"
    }
    fn frames(&self) -> &'static [&'static str] {
        &[f::CONFIG_GET, f::CONFIG_SET]
    }
    fn handle(&self, env: &Envelope, ctx: &FrameCtx) -> Result<Vec<Envelope>, Refusal> {
        let cards = declarations(&self.plugins_dir);
        let reply = |ty: &str, d: Value| {
            let mut e = Envelope::new(ty, d.to_string());
            e.request_id = env.request_id.clone();
            e
        };
        if env.r#type == f::CONFIG_GET {
            return Ok(vec![reply(f::CONFIG_SCHEMA, json!({"rev": 0, "declarations": cards})), reply(f::CONFIG_VALUES, json!({"rev": 0, "rows": self.rows(&cards)}))]);
        }
        let d: Value = serde_json::from_str(&env.data).map_err(|e| Refusal::new(f::CONFIG_SET, format!("bad payload ({e})")))?;
        let (node, key) = (d.get("node").and_then(Value::as_str).unwrap_or(""), d.get("key").and_then(Value::as_str).unwrap_or(""));
        if let Some(why) = super::settings::owner_refusal(key, ctx.owner) {
            return Err(Refusal::new(f::CONFIG_SET, why));
        }
        let fl = field(&cards, node, key).ok_or_else(|| Refusal::new(f::CONFIG_SET, format!("no plugin declares setting {key} on {node}")))?;
        let value = d.get("value").cloned().unwrap_or(Value::Null);
        let value = if value.is_null() { value } else { checked(fl, &value).map_err(|e| Refusal::new(f::CONFIG_SET, e))? };
        // SETTINGS-EVENT-1: the one write; every client sees `config_changed`, the bus sees `settings.changed`, and the
        // sender gets the change as its own answer (and settles its in-flight edit).
        let changed = self.settings.write(key, Some(&value), &json!({}), ctx, node).map_err(|e| Refusal::new(f::CONFIG_SET, e))?;
        Ok(vec![reply(f::CONFIG_CHANGED, changed)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use infantry_core::db::Db;
    use std::sync::Arc;

    fn world() -> (ConfigUnit, PathBuf) {
        let root = std::env::temp_dir().join(format!("cfg-unit-{}", uuid::Uuid::new_v4()));
        let m = root.join("official").join("Demo_Plug");
        std::fs::create_dir_all(&m).unwrap();
        std::fs::write(
            m.join("module.json"),
            r#"{"name":"Demo_Plug","daemon":{"config":[{"node":"Demo_Plug.tab","title":"Demo","fields":[{"key":"demo.refreshSeconds","type":"number","default":30,"min":0,"max":3600,"scope":"app"}]}]}}"#,
        )
        .unwrap();
        let db = Arc::new(Db::open(root.join("infantry.db")).unwrap());
        db.write(|c| c.execute_batch("CREATE TABLE IF NOT EXISTS settings (key TEXT NOT NULL PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL)")).unwrap();
        (ConfigUnit { settings: SettingsUnit { db }, plugins_dir: Some(root.clone()) }, root)
    }
    fn ask(u: &ConfigUnit, ty: &str, data: Value) -> Result<Vec<Envelope>, Refusal> {
        u.handle(&Envelope::new(ty, data.to_string()), &FrameCtx { conn_id: 1, owner: true, bus: Default::default() })
    }
    fn rows(u: &ConfigUnit) -> Value {
        let out = ask(u, f::CONFIG_GET, json!({})).unwrap();
        assert_eq!(out[0].r#type, f::CONFIG_SCHEMA);
        assert_eq!(serde_json::from_str::<Value>(&out[0].data).unwrap()["declarations"][0]["node"], "Demo_Plug.tab");
        serde_json::from_str::<Value>(&out[1].data).unwrap()["rows"].clone()
    }

    /// SETTINGS-EVENT-1 (plan 5b): both doors announce a write the same two ways, `config_changed` to clients and
    /// `settings.changed` on the bus (the usage report and script hooks listen to it).
    #[test]
    fn both_doors_emit_config_changed_and_settings_changed() {
        let (u, root) = world();
        let s = CheckedSettingsUnit { settings: SettingsUnit { db: u.settings.db.clone() }, plugins_dir: Some(root.clone()) };
        let bus = infantry_core::bus::EventBus::new(16);
        let ctx = FrameCtx { conn_id: 1, owner: true, bus: bus.clone() };
        let (mut frames, mut events) = (bus.subscribe(), bus.subscribe_events());
        let drain = |frames: &mut tokio::sync::broadcast::Receiver<Envelope>, events: &mut tokio::sync::broadcast::Receiver<infantry_core::bus::NamedEvent>| {
            let f: Vec<Value> = std::iter::from_fn(|| frames.try_recv().ok()).filter(|e| e.r#type == f::CONFIG_CHANGED).map(|e| serde_json::from_str(&e.data).unwrap()).collect();
            let e: Vec<Value> = std::iter::from_fn(|| events.try_recv().ok()).filter(|e| e.name == "settings.changed").map(|e| e.payload).collect();
            (f, e)
        };
        u.handle(&Envelope::new(f::CONFIG_SET, json!({"node": "Demo_Plug.tab", "key": "demo.refreshSeconds", "value": 45}).to_string()), &ctx).unwrap();
        let (fr, ev) = drain(&mut frames, &mut events);
        assert_eq!((fr.len(), ev.len()), (1, 1), "config_set: one frame, one event");
        assert_eq!(ev[0]["key"], "demo.refreshSeconds");
        s.handle(&Envelope::new(super::super::settings::SETTINGS_SET, json!({"key": "demo.refreshSeconds", "value": 50}).to_string()), &ctx).unwrap();
        let (fr, ev) = drain(&mut frames, &mut events);
        assert_eq!((fr.len(), ev.len()), (1, 1), "settings_set: one frame, one event");
        assert_eq!((fr[0]["node"].clone(), fr[0]["value"].clone(), fr[0]["scope"].clone()), (json!("Demo_Plug.tab"), json!(50), json!("app")));
        s.handle(&Envelope::new(super::super::settings::SETTINGS_SET, json!({"key": "demo.free", "value": 9, "scope": "project", "project": "p1"}).to_string()), &ctx).unwrap();
        let (fr, _) = drain(&mut frames, &mut events);
        assert_eq!((fr[0]["scope"].clone(), fr[0]["project"].clone()), (json!("project"), json!("p1")), "a scoped write names its target");
        // settings_set keeps refusing an app-scope clear; config_set clears to the default and still announces it.
        assert!(s.handle(&Envelope::new(super::super::settings::SETTINGS_SET, json!({"key": "demo.refreshSeconds", "value": null}).to_string()), &ctx).is_err());
        u.handle(&Envelope::new(f::CONFIG_SET, json!({"node": "Demo_Plug.tab", "key": "demo.refreshSeconds", "value": null}).to_string()), &ctx).unwrap();
        let (fr, ev) = drain(&mut frames, &mut events);
        assert_eq!((fr.len(), ev.len(), u.settings.app("demo.refreshSeconds")), (1, 1, None));
        let _ = std::fs::remove_dir_all(root);
    }

    /// SETTINGS-SCOPED-1 (plan 5e): a key read for the whole app refuses a project value instead of storing one nothing
    /// reads (`usage.pacing`, and a field declared app/daemon/device); a free key takes it; the answer names its target.
    #[test]
    fn app_only_keys_refuse_a_scoped_value_and_answers_name_their_target() {
        let (u, root) = world();
        let s = CheckedSettingsUnit { settings: SettingsUnit { db: u.settings.db.clone() }, plugins_dir: Some(root.clone()) };
        let ctx = FrameCtx { conn_id: 1, owner: true, bus: Default::default() };
        let set = |d: Value| s.handle(&Envelope::new(super::super::settings::SETTINGS_SET, d.to_string()), &ctx);
        let e = set(json!({"key": "usage.pacing", "value": {"maxWorkers": 3}, "scope": "project", "project": "p1"})).err().unwrap().0;
        assert!(e.contains("usage.pacing takes no project value"), "{e}");
        assert_eq!(u.settings.stored("@scope/project/p1/usage.pacing"), None, "nothing stored");
        assert!(set(json!({"key": "usage.pacing", "value": {"maxWorkers": 3}})).is_ok(), "app scope still takes it");
        assert!(set(json!({"key": "demo.refreshSeconds", "value": 5, "scope": "project", "project": "p1"})).err().unwrap().0.contains("declared scope is app"));
        let out = set(json!({"key": "demo.free", "value": 5, "scope": "project", "project": "p1"})).unwrap();
        let a: Value = serde_json::from_str(&out[0].data).unwrap();
        assert_eq!((a["value"].clone(), a["target"].clone()), (json!(5), json!({"project": "p1"})));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn config_set_refuses_an_agent_on_an_owner_key() {
        let (u, root) = world();
        let set = |owner: bool| u.handle(&Envelope::new(f::CONFIG_SET, json!({"node": "Demo_Plug.tab", "key": "limits.runners.auditShown", "value": 5}).to_string()), &FrameCtx { conn_id: 1, owner, bus: Default::default() });
        assert!(set(false).err().unwrap().0.contains("needs the owner credential"));
        // The owner passes the gate (then meets the usual "no plugin declares" refusal for this undeclared key).
        assert!(!set(true).err().unwrap().0.contains("owner credential"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn settings_set_obeys_the_declared_range_on_every_scope() {
        let (u, root) = world();
        let s = CheckedSettingsUnit { settings: SettingsUnit { db: u.settings.db.clone() }, plugins_dir: Some(root.clone()) };
        let ctx = FrameCtx { conn_id: 1, owner: true, bus: Default::default() };
        let set = |d: Value| s.handle(&Envelope::new(super::super::settings::SETTINGS_SET, d.to_string()), &ctx);
        let e = set(json!({"key": "demo.refreshSeconds", "value": 99999})).err().unwrap().0;
        assert!(e.contains("at most 3600"), "{e}");
        assert!(set(json!({"key": "demo.refreshSeconds", "value": 99999, "scope": "project", "project": "p"})).is_err());
        assert!(set(json!({"key": "demo.refreshSeconds", "value": "60"})).is_ok());
        assert_eq!(u.settings.app("demo.refreshSeconds"), Some(json!(60)), "stored as the same number config_set stores");
        assert!(set(json!({"key": "undeclared.key", "value": 99999})).is_ok());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn declared_settings_read_change_zero_and_unknown() {
        let (u, root) = world();
        assert_eq!(rows(&u), json!([])); // nothing stored: the app resolves the declared default
        ask(&u, f::CONFIG_SET, json!({"node":"Demo_Plug.tab","key":"demo.refreshSeconds","value":45})).unwrap();
        assert_eq!(rows(&u)[0]["value"], 45);
        assert_eq!(u.settings.app("demo.refreshSeconds"), Some(json!(45))); // the settings_get door sees the same row
        ask(&u, f::CONFIG_SET, json!({"node":"Demo_Plug.tab","key":"demo.refreshSeconds","value":0})).unwrap();
        assert_eq!(rows(&u)[0]["value"], 0); // 0 is a stored value (refresh off), not "unset"
        assert!(ask(&u, f::CONFIG_SET, json!({"node":"Demo_Plug.tab","key":"demo.refreshSeconds","value":-1})).is_err());
        assert!(ask(&u, f::CONFIG_SET, json!({"node":"Demo_Plug.tab","key":"demo.refreshSeconds","value":"x"})).is_err());
        let e = ask(&u, f::CONFIG_SET, json!({"node":"Demo_Plug.tab","key":"nope.key","value":1})).unwrap_err();
        assert!(e.0.starts_with("config_set refused:"), "{}", e.0);
        ask(&u, f::CONFIG_SET, json!({"node":"Demo_Plug.tab","key":"demo.refreshSeconds","value":null})).unwrap();
        assert_eq!(rows(&u), json!([]));
        let _ = std::fs::remove_dir_all(root);
    }
}
