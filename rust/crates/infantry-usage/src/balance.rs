// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! Data-driven provider accounting descriptors and the `reup_balance` (prepaid / top-up credit) meter.
//!
//! A provider's service kind, endpoint, credential locations, JSON field mapping, local spend source and display
//! label are DATA ([`BUILTIN_DESCRIPTORS`] merged with the `usage.providers` setting). Nothing in this module names a
//! provider id: a new re-up provider is a descriptor change, not a code change.
//!
//! One prepaid balance has two figures, each with its own ordered chain:
//! - `left`: owner override -> live balance endpoint (or the last good reading kept as `cached`) -> unknown + reason.
//! - `spent`: owner override -> live endpoint field (when the API exposes one) -> local session cost records -> unknown.
//! Unknown is never 0: a missing credential, absent endpoint or unparseable body keeps `None` and a fixed reason.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::SystemTime;

use infantry_protocol::usage::{BalanceFigure, ProviderLimits, ReupBalance, UsageReport};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::limits::{reason, LimitHttp, LimitSource};
use crate::util;

/// Setting: provider descriptor overrides / additions, keyed by provider (meter) id.
pub const PROVIDERS_SETTING: &str = "usage.providers";
/// Setting: owner overrides of re-up balance figures: `{meter: {left?, spent?, currency?, until}}`.
pub const BALANCE_OVERRIDES_SETTING: &str = "usage.balanceOverrides";

pub const SERVICE_PLAN_WINDOW: &str = "plan_window";
pub const SERVICE_REUP_BALANCE: &str = "reup_balance";
pub const SERVICE_UNKNOWN: &str = "unknown";

const BUILTIN_DESCRIPTORS: &str = include_str!("../resources/providers.json");

/// One credential location a descriptor may declare; tried in order, first non-blank wins.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CredentialLoc {
    /// Environment variable name.
    pub env: Option<String>,
    /// Vault secret name (the daemon wires its keystore; absent in a standalone run).
    pub secret: Option<String>,
    /// JSON file (`~` and `${VAR}` expanded).
    pub file: Option<String>,
    /// Dotted path inside that JSON file.
    pub path: Option<String>,
}

/// The balance endpoint part of a descriptor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BalanceDesc {
    pub url: String,
    #[serde(default)]
    pub credentials: Vec<CredentialLoc>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Header the credential is sent in (default `Authorization`).
    pub header: Option<String>,
    /// Prefix before the credential (default `Bearer `).
    pub prefix: Option<String>,
    /// Dotted path to an array of balance objects (e.g. `balance_infos`); absent = the root is the object.
    pub array: Option<String>,
    /// Field name/path of the currency inside the object, or a literal `currency`.
    pub currency_field: Option<String>,
    pub currency: Option<String>,
    /// Dotted paths inside the balance object.
    pub left: Option<String>,
    pub spent: Option<String>,
    pub granted: Option<String>,
    pub topped_up: Option<String>,
    pub resets_at: Option<String>,
}

/// Local session records that report cost per request (a fallback for `spent`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalSpendDesc {
    pub dirs: Vec<String>,
    /// Dotted JSON path of the cost in a JSONL line (`message.usage.cost.total`).
    pub amount_path: String,
    /// Optional dotted path whose string value must match `filter_values`.
    pub filter_path: Option<String>,
    #[serde(default)]
    pub filter_values: Vec<String>,
    pub currency: Option<String>,
    /// Lines must contain one of these hints before being parsed (none = every line).
    #[serde(default)]
    pub line_hints: Vec<String>,
}

/// One provider's accounting declaration (data).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderDescriptor {
    pub label: Option<String>,
    /// `plan_window` | `reup_balance` | `unknown`.
    pub service_kind: Option<String>,
    pub note: Option<String>,
    /// Optional human period name (e.g. "Monthly"); a reset time comes from `balance.resetsAt` when the API states it.
    pub period: Option<String>,
    pub balance: Option<BalanceDesc>,
    pub local_spend: Option<LocalSpendDesc>,
}

impl ProviderDescriptor {
    pub fn kind(&self) -> &str {
        match self.service_kind.as_deref().map(str::trim).map(str::to_lowercase).as_deref() {
            Some(SERVICE_PLAN_WINDOW) => SERVICE_PLAN_WINDOW,
            Some(SERVICE_REUP_BALANCE) => SERVICE_REUP_BALANCE,
            _ => SERVICE_UNKNOWN,
        }
    }
}

fn parse_descriptor_map(v: &Value) -> Option<BTreeMap<String, ProviderDescriptor>> {
    let map = v.get("providers").and_then(Value::as_object).or_else(|| v.as_object())?;
    let mut out = BTreeMap::new();
    for (id, d) in map {
        if let Ok(desc) = serde_json::from_value::<ProviderDescriptor>(d.clone()) {
            out.insert(id.trim().to_lowercase(), desc);
        }
    }
    Some(out)
}

/// The shipped descriptors (data file, no provider id in code).
pub fn builtin_descriptors() -> BTreeMap<String, ProviderDescriptor> {
    serde_json::from_str::<Value>(BUILTIN_DESCRIPTORS).ok().and_then(|v| parse_descriptor_map(&v)).unwrap_or_default()
}

/// Descriptors from the shipped data merged with an optional `usage.providers` setting value (keys replace).
pub fn descriptors_with(overrides: Option<&Value>) -> BTreeMap<String, ProviderDescriptor> {
    let mut out = builtin_descriptors();
    if let Some(v) = overrides {
        if let Some(extra) = parse_descriptor_map(v) {
            for (k, d) in extra {
                out.insert(k, d);
            }
        }
    }
    out
}

/// Owner override of one re-up meter's displayed figures, `until` epoch ms.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BalanceOverride {
    pub left: Option<f64>,
    pub spent: Option<f64>,
    pub currency: Option<String>,
    pub until: i64,
}

pub fn parse_balance_overrides(v: &Value) -> Result<BTreeMap<String, BalanceOverride>, String> {
    let map: BTreeMap<String, BalanceOverride> = serde_json::from_value(v.clone())
        .map_err(|_| r#"must be {meter: {"left": n?, "spent": n?, "currency": "USD"?, "until": epochMs}}"#.to_string())?;
    for (k, o) in &map {
        if k.trim().is_empty() {
            return Err("meter name is blank".into());
        }
        for (name, amount) in [("left", o.left), ("spent", o.spent)] {
            if amount.is_some_and(|a| !a.is_finite() || a < 0.0) {
                return Err(format!("{name} of '{k}' must be a non-negative amount"));
            }
        }
    }
    Ok(map)
}

/// Resolves credentials for descriptors: env, vault secret (when the daemon wires one), then JSON files.
pub struct CredentialSources {
    env: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    home: PathBuf,
    secret: RwLock<Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>>,
}

impl CredentialSources {
    pub fn new<F>(env: F, home: PathBuf) -> Arc<Self>
    where
        F: Fn(&str) -> Option<String> + Send + Sync + 'static,
    {
        Arc::new(CredentialSources { env: Arc::new(env), home, secret: RwLock::new(None) })
    }

    /// A vault lookup: name -> non-blank value.
    pub fn set_secret(&self, f: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>) {
        *self.secret.write().unwrap_or_else(|p| p.into_inner()) = Some(f);
    }

    pub fn env(&self, key: &str) -> Option<String> {
        (self.env)(key)
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    fn expand(&self, raw: &str) -> Option<String> {
        let mut s = raw.trim().to_string();
        if let Some(rest) = s.strip_prefix('~') {
            if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
                s = format!("{}{}", self.home.display(), rest);
            }
        }
        // ${NAME} placeholders: an unset variable makes this location unusable (never a literal path).
        while let Some(start) = s.find("${") {
            let end = s[start + 2..].find('}')? + start + 2;
            let name = &s[start + 2..end];
            let val = (self.env)(name)?;
            s.replace_range(start..=end, &val);
        }
        let s = s.trim().trim_matches('"').to_string();
        (!s.is_empty()).then_some(s)
    }

    pub fn resolve(&self, locs: &[CredentialLoc]) -> Option<String> {
        for loc in locs {
            let got = if let Some(env) = loc.env.as_deref() {
                self.env(env)
            } else if let Some(secret) = loc.secret.as_deref() {
                self.secret.read().unwrap_or_else(|p| p.into_inner()).as_ref().and_then(|f| f(secret))
            } else if let (Some(file), Some(path)) = (loc.file.as_deref(), loc.path.as_deref()) {
                self.expand(file).and_then(|p| read_json_path(Path::new(&p), path))
            } else {
                None
            };
            if let Some(v) = got.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
                return Some(v);
            }
        }
        None
    }
}

fn read_json_path(path: &Path, dotted: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    match dotted_path(&root, dotted)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn dotted_path<'a>(v: &'a Value, dotted: &str) -> Option<&'a Value> {
    let mut cur = v;
    for part in dotted.split('.').filter(|p| !p.is_empty()) {
        cur = match cur {
            Value::Object(o) => o.get(part)?,
            Value::Array(a) => a.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn amount_of(v: Option<&Value>) -> Option<f64> {
    let n = match v? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn field_amount(obj: &Value, field: Option<&str>) -> Option<f64> {
    field.and_then(|f| amount_of(dotted_path(obj, f)))
}

#[derive(Debug, Clone, Default, PartialEq)]
struct ParsedBalance {
    left: Option<f64>,
    spent: Option<f64>,
    granted: Option<f64>,
    topped_up: Option<f64>,
    currency: Option<String>,
    resets_at: Option<i64>,
}

fn pick_balance_object<'a>(root: &'a Value, desc: &BalanceDesc) -> Option<&'a Value> {
    let Some(array_path) = desc.array.as_deref() else {
        return root.is_object().then_some(root);
    };
    let arr = dotted_path(root, array_path)?.as_array()?;
    arr.iter().find(|o| o.is_object() && field_amount(o, desc.left.as_deref()).is_some()).or_else(|| arr.iter().find(|o| o.is_object()))
}

fn parse_balance(body: &str, desc: &BalanceDesc) -> Option<ParsedBalance> {
    let root: Value = serde_json::from_str(body).ok()?;
    let o = pick_balance_object(&root, desc)?;
    let left = field_amount(o, desc.left.as_deref());
    let spent = field_amount(o, desc.spent.as_deref());
    let granted = field_amount(o, desc.granted.as_deref());
    let topped_up = field_amount(o, desc.topped_up.as_deref());
    let currency = desc
        .currency_field
        .as_deref()
        .and_then(|f| dotted_path(o, f).and_then(Value::as_str))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| desc.currency.clone());
    let resets_at = desc.resets_at.as_deref().and_then(|f| dotted_path(o, f)).and_then(|v| Some(util::time_of(Some(v)))).flatten();
    if left.is_none() && spent.is_none() && granted.is_none() && topped_up.is_none() {
        return None;
    }
    Some(ParsedBalance { left, spent, granted, topped_up, currency, resets_at })
}

/// Per-file local spend cache keyed by (descriptor signature, file, size, mtime): only grown/changed files re-read.
#[derive(Default)]
pub struct LocalSpendCache {
    files: Mutex<HashMap<(String, PathBuf), CachedFile>>,
}

#[derive(Clone)]
struct CachedFile {
    len: u64,
    modified: Option<SystemTime>,
    matched: u64,
    sum: f64,
}

#[derive(Debug, Clone, PartialEq)]
enum LocalSpend {
    Ok { amount: f64, records: u64, currency: Option<String> },
    NoSource,
    NoRecords,
}

fn collect_jsonl(dir: &Path, extension: &str, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.filter_map(Result::ok) {
        let p = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            collect_jsonl(&p, extension, depth + 1, out);
        } else if ft.is_file() && p.extension().and_then(|e| e.to_str()) == Some(extension) {
            out.push(p);
        }
    }
}

fn scan_local_spend(desc: &LocalSpendDesc, creds: &CredentialSources, cache: &LocalSpendCache) -> LocalSpend {
    let extension = "jsonl";
    let mut dirs_seen = HashSet::new();
    let mut files = Vec::new();
    for raw in &desc.dirs {
        let Some(dir) = creds.expand(raw) else { continue };
        let dir = PathBuf::from(dir);
        if !dirs_seen.insert(dir.clone()) {
            continue;
        }
        collect_jsonl(&dir, extension, 0, &mut files);
    }
    if files.is_empty() {
        return LocalSpend::NoSource;
    }
    let signature = format!(
        "{}|{}|{}|{}",
        desc.amount_path,
        desc.filter_path.as_deref().unwrap_or(""),
        desc.filter_values.join("\u{1}"),
        desc.line_hints.join("\u{1}")
    );
    let leaf = desc.amount_path.rsplit('.').next().unwrap_or(&desc.amount_path);
    let mut total = 0.0;
    let mut matched = 0u64;
    let mut lock = cache.files.lock().unwrap_or_else(|p| p.into_inner());
    for file in files {
        let Ok(meta) = std::fs::metadata(&file) else { continue };
        let len = meta.len();
        let modified = meta.modified().ok();
        let key = (signature.clone(), file.clone());
        if let Some(c) = lock.get(&key) {
            if c.len == len && c.modified == modified {
                total += c.sum;
                matched += c.matched;
                continue;
            }
        }
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let mut file_sum = 0.0;
        let mut file_matched = 0u64;
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if !desc.line_hints.is_empty() && !desc.line_hints.iter().any(|h| line.contains(h)) {
                continue;
            }
            if !line.contains(leaf) {
                continue;
            }
            let Ok(o) = serde_json::from_str::<Value>(line) else { continue };
            if let (Some(fp), false) = (desc.filter_path.as_deref(), desc.filter_values.is_empty()) {
                let got = dotted_path(&o, fp).and_then(Value::as_str);
                if !got.is_some_and(|g| desc.filter_values.iter().any(|v| v == g)) {
                    continue;
                }
            }
            let Some(amount) = amount_of(dotted_path(&o, &desc.amount_path)) else { continue };
            file_sum += amount;
            file_matched += 1;
        }
        lock.insert(key, CachedFile { len, modified, matched: file_matched, sum: file_sum });
        total += file_sum;
        matched += file_matched;
    }
    if matched == 0 {
        LocalSpend::NoRecords
    } else {
        LocalSpend::Ok { amount: total, records: matched, currency: desc.currency.clone() }
    }
}

fn unknown_figure(why: &str) -> BalanceFigure {
    BalanceFigure { amount: None, source: SERVICE_UNKNOWN.into(), reason: Some(why.into()) }
}

/// The unknown figure carrying [why] (used when an expired cached reading is dropped).
pub fn unknown_for_reason(why: &str) -> BalanceFigure {
    unknown_figure(why)
}

/// Generic `reup_balance` source: left from the descriptor's balance endpoint, spent from the endpoint's own field or
/// the descriptor's local spend records.
pub struct ReupBalanceSource {
    provider: String,
    descriptor: ProviderDescriptor,
    http: Arc<dyn LimitHttp>,
    creds: Arc<CredentialSources>,
    cache: Arc<LocalSpendCache>,
}

impl ReupBalanceSource {
    pub fn new(provider: impl Into<String>, descriptor: ProviderDescriptor, http: Arc<dyn LimitHttp>, creds: Arc<CredentialSources>, cache: Arc<LocalSpendCache>) -> Self {
        ReupBalanceSource { provider: provider.into().trim().to_lowercase(), descriptor, http, creds, cache }
    }

    fn read_balance_endpoint(&self, now: i64) -> (Option<ParsedBalance>, Option<String>, Option<i64>) {
        let Some(desc) = self.descriptor.balance.as_ref() else {
            return (None, Some(reason::ENDPOINT_NOT_EXPOSED.into()), None);
        };
        let url = if desc.url.contains("${") || desc.url.starts_with('~') {
            match self.creds.expand(&desc.url) {
                Some(u) => u,
                None => return (None, Some(reason::BAD_RESPONSE.into()), None),
            }
        } else {
            desc.url.trim().to_string()
        };
        if url.is_empty() {
            return (None, Some(reason::ENDPOINT_NOT_EXPOSED.into()), None);
        }
        let Some(secret) = self.creds.resolve(&desc.credentials) else {
            return (None, Some(reason::NO_CREDENTIALS.into()), None);
        };
        let header = desc.header.as_deref().unwrap_or("Authorization");
        let prefix = desc.prefix.as_deref().unwrap_or("Bearer ");
        let mut hs: Vec<(&str, String)> = desc.headers.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        hs.push((header, format!("{prefix}{secret}")));
        drop(secret);
        let resp = match self.http.get(&url, &hs) {
            Ok(r) => r,
            Err(_) => return (None, Some(reason::NETWORK.into()), None),
        };
        drop(hs);
        if let Some(why) = reason::of_status(resp.status) {
            return (None, Some(why), resp.retry_after_ms.map(|ms| now + ms));
        }
        match parse_balance(&resp.body, desc) {
            Some(p) => {
                if p.left.is_none() && p.spent.is_none() {
                    (None, Some(if desc.left.is_none() { reason::ENDPOINT_NOT_EXPOSED.into() } else { reason::BAD_RESPONSE.into() }), None)
                } else {
                    (Some(p), None, None)
                }
            }
            None => (None, Some(reason::BAD_RESPONSE.into()), None),
        }
    }
}

impl LimitSource for ReupBalanceSource {
    fn provider(&self) -> &str {
        &self.provider
    }

    fn unknown_balance(&self, now: i64, why: &str) -> Option<ReupBalance> {
        Some(ReupBalance {
            kind: SERVICE_REUP_BALANCE.into(),
            label: self.descriptor.label.clone(),
            currency: self.descriptor.balance.as_ref().and_then(|b| b.currency.clone()).or_else(|| self.descriptor.local_spend.as_ref().and_then(|l| l.currency.clone())),
            left: unknown_figure(why),
            spent: unknown_figure(why),
            granted: None,
            topped_up: None,
            period: self.descriptor.period.clone(),
            resets_at: None,
            observed_at: now,
            stale: false,
            override_until: None,
        })
    }

    fn read(&self, now: i64) -> ProviderLimits {
        let (parsed, endpoint_reason, retry_at) = self.read_balance_endpoint(now);
        let mut currency = parsed.as_ref().and_then(|p| p.currency.clone()).or_else(|| self.descriptor.local_spend.as_ref().and_then(|l| l.currency.clone()));

        let left = match parsed.as_ref().and_then(|p| p.left) {
            Some(a) => BalanceFigure { amount: Some(a), source: "live".into(), reason: None },
            None => unknown_figure(endpoint_reason.as_deref().unwrap_or(reason::ENDPOINT_NOT_EXPOSED)),
        };
        let mut spent = match parsed.as_ref().and_then(|p| p.spent) {
            Some(a) => BalanceFigure { amount: Some(a), source: "live".into(), reason: None },
            None => unknown_figure(if self.descriptor.local_spend.is_some() {
                reason::NO_LOCAL_RECORDS
            } else if let Some(r) = endpoint_reason.as_deref() {
                r
            } else {
                reason::ENDPOINT_NOT_EXPOSED
            }),
        };
        if spent.amount.is_none() {
            if let Some(ls) = self.descriptor.local_spend.as_ref() {
                match scan_local_spend(ls, &self.creds, &self.cache) {
                    LocalSpend::Ok { amount, records: _, currency: cur } => {
                        spent = BalanceFigure { amount: Some(amount), source: "local".into(), reason: None };
                        if currency.is_none() {
                            currency = cur;
                        }
                    }
                    LocalSpend::NoRecords => spent = unknown_figure(reason::NO_LOCAL_RECORDS),
                    LocalSpend::NoSource => spent = unknown_figure(reason::NO_LOCAL_SOURCE),
                }
            }
        }

        let reason_out = endpoint_reason
            .clone()
            .or_else(|| (left.amount.is_none() && spent.amount.is_none()).then(|| left.reason.clone().unwrap_or_else(|| reason::SOURCE_FAILED.into())));
        let status = if reason_out.is_none() { "ok" } else { "unknown" };
        let balance = ReupBalance {
            kind: SERVICE_REUP_BALANCE.into(),
            label: self.descriptor.label.clone(),
            currency,
            left,
            spent,
            granted: parsed.as_ref().and_then(|p| p.granted),
            topped_up: parsed.as_ref().and_then(|p| p.topped_up),
            period: self.descriptor.period.clone(),
            resets_at: parsed.as_ref().and_then(|p| p.resets_at),
            observed_at: now,
            stale: false,
            override_until: None,
        };
        ProviderLimits {
            provider: self.provider.clone(),
            status: status.into(),
            windows: Vec::new(),
            reason: reason_out,
            observed_at: now,
            stale: false,
            retry_at,
            balance: Some(balance),
        }
    }
}

/// One `reup_balance` source per descriptor whose `serviceKind` is `reup_balance`.
pub fn sources_from_descriptors(
    descriptors: &BTreeMap<String, ProviderDescriptor>,
    http: Arc<dyn LimitHttp>,
    creds: Arc<CredentialSources>,
    cache: Arc<LocalSpendCache>,
) -> Vec<Arc<dyn LimitSource>> {
    descriptors
        .iter()
        .filter(|(_, d)| d.kind() == SERVICE_REUP_BALANCE)
        .map(|(id, d)| Arc::new(ReupBalanceSource::new(id.clone(), d.clone(), http.clone(), creds.clone(), cache.clone())) as Arc<dyn LimitSource>)
        .collect()
}

/// Apply the owner's active overrides and stale markers to a report's balance blocks (the effective displayed figures).
pub fn finalize_report(report: &mut UsageReport, overrides: &BTreeMap<String, BalanceOverride>, now: i64) {
    for m in &mut report.meters {
        let Some(b) = m.balance.as_mut() else { continue };
        if b.stale {
            if b.left.amount.is_some() && b.left.source == "live" {
                b.left.source = "cached".into();
            }
            if b.spent.amount.is_some() && b.spent.source == "live" {
                b.spent.source = "cached".into();
            }
            if let Some(r) = &m.reason {
                if b.left.reason.is_none() {
                    b.left.reason = Some(r.clone());
                }
            }
        }
        let Some(o) = overrides.get(&m.meter).filter(|o| o.until > now) else { continue };
        if let Some(v) = o.left {
            b.left = BalanceFigure { amount: Some(v), source: "override".into(), reason: None };
        }
        if let Some(v) = o.spent {
            b.spent = BalanceFigure { amount: Some(v), source: "override".into(), reason: None };
        }
        if let Some(c) = o.currency.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            b.currency = Some(c.to_string());
        }
        b.override_until = Some(o.until);
    }
}

/// A plain formatting helper for tests/display: two decimals for a currency amount.
pub fn fmt_amount(a: f64) -> String {
    format!("{a:.2}")
}

/// One line for CLI/MCP: `left 3.23 USD [live], spent 2.46 USD [local], updated <stamp>`.
pub fn text_line(b: &ReupBalance, now: i64) -> String {
    let cur = b.currency.as_deref().unwrap_or("").trim();
    let fig = |f: &BalanceFigure, word: &str| match f.amount {
        Some(a) => format!("{word} {} {} [{}]", fmt_amount(a), cur, f.source).replace("  ", " "),
        None => format!("{word} unknown ({}) [{}]", f.reason.as_deref().unwrap_or(reason::SOURCE_FAILED), f.source),
    };
    let mut out = format!("{}, {}", fig(&b.left, "left"), fig(&b.spent, "spent"));
    if let Some(p) = b.period.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        out.push_str(&format!(", {p}"));
    }
    if let Some(r) = b.resets_at {
        out.push_str(&format!(", resets in {}", util::until(r, now)));
    }
    if let Some(u) = b.override_until.filter(|u| *u > now) {
        out.push_str(&format!(", override ends in {}", util::until(u, now)));
    }
    out.push_str(&format!(", updated {}", util::stamp(b.observed_at)));
    if b.stale {
        out.push_str(" (last good reading)");
    }
    out
}

/// Owner override command helper: active overrides for a meter at `now` (used by service/CLI).
pub fn active_override(overrides: &BTreeMap<String, BalanceOverride>, meter: &str, now: i64) -> Option<BalanceOverride> {
    overrides.get(&meter.trim().to_lowercase()).filter(|o| o.until > now).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MemoryStore, UsageConfig, UsageStore};
    use crate::limits::{HttpResponse, LimitService};
    use infantry_protocol::usage::{UsageSet, PacingRule};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const NOW: i64 = 1_800_000_000_000;

    struct FakeHttp {
        status: u16,
        body: String,
        calls: AtomicUsize,
        auth: Mutex<String>,
    }
    impl FakeHttp {
        fn ok(body: &str) -> Arc<Self> {
            Arc::new(FakeHttp { status: 200, body: body.into(), calls: AtomicUsize::new(0), auth: Mutex::new(String::new()) })
        }
        fn status(status: u16) -> Arc<Self> {
            Arc::new(FakeHttp { status, body: "{}".into(), calls: AtomicUsize::new(0), auth: Mutex::new(String::new()) })
        }
    }
    impl LimitHttp for FakeHttp {
        fn get(&self, _url: &str, headers: &[(&str, String)]) -> Result<HttpResponse, ()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some((_, v)) = headers.iter().find(|(k, _)| *k == "Authorization") {
                *self.auth.lock().unwrap() = v.clone();
            }
            Ok(HttpResponse { status: self.status, body: self.body.clone(), retry_after_ms: None })
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("infantry-balance-{tag}-{}-{}", std::process::id(), util::now_ms()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn creds(env: &[(&str, &str)], home: &Path) -> Arc<CredentialSources> {
        let pairs: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let f = move |k: &str| pairs.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        CredentialSources::new(f, home.to_path_buf())
    }

    fn pi_like_descriptor(dir: &str) -> ProviderDescriptor {
        ProviderDescriptor {
            label: Some("PI".into()),
            service_kind: Some(SERVICE_REUP_BALANCE.into()),
            balance: Some(BalanceDesc {
                url: "https://example.invalid/user/balance".into(),
                credentials: vec![CredentialLoc { env: Some("TEST_API_KEY".into()), ..Default::default() }],
                array: Some("balance_infos".into()),
                currency_field: Some("currency".into()),
                left: Some("total_balance".into()),
                granted: Some("granted_balance".into()),
                topped_up: Some("topped_up_balance".into()),
                ..Default::default()
            }),
            local_spend: Some(LocalSpendDesc {
                dirs: vec![format!("{dir}/sessions")],
                amount_path: "message.usage.cost.total".into(),
                filter_path: Some("message.provider".into()),
                filter_values: vec!["deepseek".into()],
                currency: Some("USD".into()),
                line_hints: vec!["\"usage\"".into()],
            }),
            ..Default::default()
        }
    }

    fn write_session(dir: &Path, lines: &[&str]) {
        let sub = dir.join("sessions").join("p");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("s.jsonl"), lines.join("\n")).unwrap();
    }

    #[test]
    fn descriptors_are_data_merged_with_the_setting_and_no_code_names_a_provider() {
        let builtins = builtin_descriptors();
        assert_eq!(builtins["claude"].kind(), SERVICE_PLAN_WINDOW);
        assert_eq!(builtins["opencode-go"].kind(), SERVICE_PLAN_WINDOW);
        assert_eq!(builtins["pi"].kind(), SERVICE_REUP_BALANCE);
        let extra = serde_json::json!({"providers": {"acme": {"label": "Acme", "serviceKind": "reup_balance"}}});
        let all = descriptors_with(Some(&extra));
        assert_eq!(all["acme"].kind(), SERVICE_REUP_BALANCE);
        // A provider not declared is unknown, not guessed.
        assert_eq!(builtins.get("codex").map(|d| d.kind()).unwrap_or(SERVICE_UNKNOWN), SERVICE_UNKNOWN);
        // Only `reup_balance` descriptors become balance sources; a new provider is a descriptor change.
        let http: Arc<dyn LimitHttp> = FakeHttp::ok("{}");
        let c = creds(&[], Path::new("."));
        let ids: Vec<String> = sources_from_descriptors(&all, http, c, Arc::new(LocalSpendCache::default())).iter().map(|s| s.provider().to_string()).collect();
        assert_eq!(ids, vec!["acme".to_string(), "pi".to_string()], "acme was added as data; claude/opencode-go stay plan_window");
    }

    #[test]
    fn reup_source_reads_balance_and_local_spend_and_keeps_unknown_never_zero() {
        let dir = temp_dir("source");
        write_session(&dir, &[
            r#"{"type":"message","message":{"role":"assistant","provider":"deepseek","usage":{"cost":{"total":1.25}}}}"#,
            r#"{"type":"message","message":{"role":"assistant","provider":"anthropic","usage":{"cost":{"total":99.0}}}}"#,
            r#"{"type":"toolResult","content":"no cost"}"#,
        ]);
        let body = r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"3.23","granted_balance":"3.24","topped_up_balance":"-0.00"}]}"#;
        let http = FakeHttp::ok(body);
        let c = creds(&[("TEST_API_KEY", "k-1")], &dir);
        let src = ReupBalanceSource::new("acme", pi_like_descriptor(dir.to_str().unwrap()), http.clone(), c, Arc::new(LocalSpendCache::default()));
        let r = src.read(NOW);
        let b = r.balance.as_ref().unwrap();
        assert_eq!((b.kind.as_str(), b.label.as_deref(), b.currency.as_deref()), (SERVICE_REUP_BALANCE, Some("PI"), Some("USD")));
        assert_eq!((b.left.amount, b.left.source.as_str(), b.spent.amount, b.spent.source.as_str()), (Some(3.23), "live", Some(1.25), "local"));
        assert_eq!((r.status.as_str(), r.reason.clone()), ("ok", None));
        assert_eq!((*http.auth.lock().unwrap()).as_str(), "Bearer k-1");

        // No credential: left unknown no_credentials, local spent still shown, never a fake 0.
        let http2 = FakeHttp::ok(body);
        let c2 = creds(&[], &dir);
        let src2 = ReupBalanceSource::new("acme", pi_like_descriptor(dir.to_str().unwrap()), http2.clone(), c2, Arc::new(LocalSpendCache::default()));
        let r2 = src2.read(NOW);
        let b2 = r2.balance.as_ref().unwrap();
        assert_eq!((b2.left.amount, b2.left.reason.as_deref()), (None, Some(reason::NO_CREDENTIALS)));
        assert_eq!((b2.spent.amount, b2.spent.source.as_str()), (Some(1.25), "local"));
        assert_eq!((r2.status.as_str(), r2.reason.as_deref()), ("unknown", Some(reason::NO_CREDENTIALS)));
        assert_eq!(http2.calls.load(Ordering::SeqCst), 0, "no credential: no HTTP call");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_endpoint_keeps_the_reason_and_never_reports_zero_and_no_local_is_unknown() {
        let dir = temp_dir("fail");
        let c = creds(&[("TEST_API_KEY", "k-1")], &dir);
        let src = ReupBalanceSource::new("acme", pi_like_descriptor(dir.to_str().unwrap()), FakeHttp::status(429), c.clone(), Arc::new(LocalSpendCache::default()));
        let r = src.read(NOW);
        let b = r.balance.as_ref().unwrap();
        assert_eq!((b.left.amount, b.left.reason.as_deref()), (None, Some(reason::RATE_LIMITED)));
        assert_eq!((b.spent.amount, b.spent.reason.as_deref()), (None, Some(reason::NO_LOCAL_SOURCE)));
        assert_eq!(r.reason.as_deref(), Some(reason::RATE_LIMITED));
        assert_eq!(r.status, "unknown");
        // No endpoint declared: endpoint_not_exposed, not 0.
        let d = ProviderDescriptor { service_kind: Some(SERVICE_REUP_BALANCE.into()), ..Default::default() };
        let src = ReupBalanceSource::new("acme", d, FakeHttp::ok("{}"), c.clone(), Arc::new(LocalSpendCache::default()));
        let b = src.read(NOW).balance.unwrap();
        assert_eq!((b.left.amount, b.left.reason.as_deref()), (None, Some(reason::ENDPOINT_NOT_EXPOSED)));
        assert_eq!((b.spent.amount, b.spent.reason.as_deref()), (None, Some(reason::ENDPOINT_NOT_EXPOSED)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn limit_service_keeps_backoff_and_the_last_good_balance_when_the_endpoint_fails() {
        let dir = temp_dir("limit");
        write_session(&dir, &[r#"{"type":"message","message":{"provider":"deepseek","usage":{"cost":{"total":2.0}}}}"#]);
        let body = r#"{"balance_infos":[{"currency":"USD","total_balance":"5.00"}]}"#;
        let seq = vec![(200u16, body.to_string()), (429, "{}".to_string())];
        let calls = Arc::new(AtomicUsize::new(0));
        struct ScriptHttp {
            seq: Vec<(u16, String)>,
            calls: Arc<AtomicUsize>,
        }
        impl LimitHttp for ScriptHttp {
            fn get(&self, _u: &str, _h: &[(&str, String)]) -> Result<HttpResponse, ()> {
                let i = self.calls.fetch_add(1, Ordering::SeqCst).min(self.seq.len() - 1);
                Ok(HttpResponse { status: self.seq[i].0, body: self.seq[i].1.clone(), retry_after_ms: None })
            }
        }
        let http: Arc<dyn LimitHttp> = Arc::new(ScriptHttp { seq, calls });
        let c = creds(&[("TEST_API_KEY", "k-1")], &dir);
        let src = Arc::new(ReupBalanceSource::new("acme", pi_like_descriptor(dir.to_str().unwrap()), http, c, Arc::new(LocalSpendCache::default())));
        let now = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
        let n2 = now.clone();
        let svc = LimitService::new(vec![src], Arc::new(|| true), Arc::new(move || n2.load(Ordering::SeqCst)), 0, Arc::new(|_| {}));
        let r = svc.snapshot(false);
        let b = r[0].balance.as_ref().unwrap();
        assert_eq!((b.left.amount, b.spent.amount), (Some(5.0), Some(2.0)));
        now.store(NOW + 60_000, Ordering::SeqCst);
        let r = svc.snapshot(false);
        let b = r[0].balance.as_ref().unwrap();
        assert_eq!((b.left.amount, r[0].stale, r[0].reason.as_deref()), (Some(5.0), true, Some(reason::RATE_LIMITED)), "last good kept, stale, with the failure reason");
        assert_eq!(r[0].retry_at, Some(NOW + 60_000 + 5 * 60_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_descriptor_period_and_reset_field_are_read_as_data() {
        let dir = temp_dir("period");
        let mut d = pi_like_descriptor(dir.to_str().unwrap());
        d.period = Some("Monthly".into());
        d.balance.as_mut().unwrap().resets_at = Some("next_reset".into());
        let body = r#"{"balance_infos":[{"currency":"EUR","total_balance":10,"next_reset":1799999999}]}"#;
        let c = creds(&[("TEST_API_KEY", "k-1")], &dir);
        let src = ReupBalanceSource::new("acme", d, FakeHttp::ok(body), c, Arc::new(LocalSpendCache::default()));
        let r = src.read(NOW);
        let b = r.balance.as_ref().unwrap();
        assert_eq!((b.period.as_deref(), b.resets_at, b.currency.as_deref()), (Some("Monthly"), Some(1_799_999_999_000), Some("EUR")));
        let line = text_line(b, NOW);
        assert!(line.contains("Monthly") && line.contains("resets in") && line.contains("10.00 EUR"), "{line}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_sources_off_still_shows_unknown_balance_with_the_reason_never_zero() {
        let dir = temp_dir("off");
        let c = creds(&[("TEST_API_KEY", "k-1")], &dir);
        let src = Arc::new(ReupBalanceSource::new("acme", pi_like_descriptor(dir.to_str().unwrap()), FakeHttp::ok("{}"), c, Arc::new(LocalSpendCache::default())));
        let svc = LimitService::new(vec![src], Arc::new(|| false), Arc::new(|| NOW), 0, Arc::new(|_| {}));
        let r = svc.snapshot(false);
        let b = r[0].balance.as_ref().expect("a re-up provider still has a balance block");
        assert_eq!((b.left.amount, b.left.reason.as_deref(), b.spent.amount, b.spent.reason.as_deref()), (None, Some(reason::LIVE_SOURCES_OFF), None, Some(reason::LIVE_SOURCES_OFF)));
        assert_eq!(r[0].reason.as_deref(), Some(reason::LIVE_SOURCES_OFF));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn override_wins_per_figure_and_falls_back_to_unknown_when_no_source_is_readable() {
        let mut overrides: BTreeMap<String, BalanceOverride> = BTreeMap::new();
        let unknown = ProviderLimits {
            provider: "pi".into(),
            status: "unknown".into(),
            windows: vec![],
            reason: Some(reason::NO_CREDENTIALS.into()),
            observed_at: NOW,
            stale: false,
            retry_at: None,
            balance: Some(ReupBalance {
                kind: SERVICE_REUP_BALANCE.into(),
                label: Some("PI".into()),
                currency: None,
                left: unknown_figure(reason::NO_CREDENTIALS),
                spent: unknown_figure(reason::NO_LOCAL_SOURCE),
                granted: None,
                topped_up: None,
                period: None,
                resets_at: None,
                observed_at: NOW,
                stale: false,
                override_until: None,
            }),
        };
        let mut report = UsageReport {
            meters: vec![infantry_protocol::usage::MeterUsage {
                meter: "pi".into(), percent: None, window: None, resets_at: None, pace_delta: None, source: "none".into(), windows: vec![],
                reason: Some(reason::NO_CREDENTIALS.into()), rule_allowance: None, r#override: None, allowance: None, running: 0,
                can_start: true, warning: None, updated_at: None, projected_percent: None, reasoning: None, balance: unknown.balance.clone(),
            }],
            rule: PacingRule::default(),
            observed_at: NOW,
        };
        overrides.insert("pi".into(), BalanceOverride { left: Some(10.5), spent: Some(4.25), currency: Some("USD".into()), until: NOW + 3_600_000 });
        finalize_report(&mut report, &overrides, NOW);
        let b = report.meters[0].balance.as_ref().unwrap();
        assert_eq!((b.left.amount, b.left.source.as_str(), b.spent.amount, b.spent.source.as_str(), b.currency.as_deref()), (Some(10.5), "override", Some(4.25), "override", Some("USD")));
        assert_eq!(b.override_until, Some(NOW + 3_600_000));
        let line = text_line(b, NOW);
        assert!(line.contains("left 10.50 USD [override]") && line.contains("spent 4.25 USD [override]"), "{line}");
        // Expired override no longer applies: a fresh report from the same reading is unknown + reason again.
        report.meters[0].balance = unknown.balance.clone();
        finalize_report(&mut report, &overrides, NOW + 4_000_000);
        let b = report.meters[0].balance.as_ref().unwrap();
        assert_eq!((b.left.amount, b.left.reason.as_deref(), b.spent.amount), (None, Some(reason::NO_CREDENTIALS), None));
        let line = text_line(b, NOW);
        assert!(line.contains("left unknown (no_credentials)") && line.contains("spent unknown"), "{line}");
    }

    #[test]
    fn usage_set_writes_validates_and_clears_the_owner_balance_override() {
        let store: Arc<dyn UsageStore> = Arc::new(MemoryStore::default());
        let cfg = UsageConfig::new(store);
        let base = UsageSet {
            meter: "pi".into(), manual_percent: None, manual_resets_at: None, clear_manual: false,
            override_workers: None, override_until: None, clear_override: false, rule: None,
            balance_left: None, balance_spent: None, balance_currency: None, balance_until: None, clear_balance: false,
        };
        assert!(cfg.apply(&UsageSet { balance_left: Some(-1.0), ..base.clone() }, NOW).unwrap_err().contains("non-negative"));
        assert!(cfg.apply(&UsageSet { balance_left: Some(5.0), balance_until: Some(NOW - 1), ..base.clone() }, NOW).unwrap_err().contains("future"));
        cfg.apply(&UsageSet { balance_left: Some(5.0), balance_spent: Some(2.0), balance_currency: Some("USD".into()), balance_until: Some(NOW + 1000), ..base.clone() }, NOW).unwrap();
        let o = cfg.balance_overrides();
        assert_eq!(o["pi"], BalanceOverride { left: Some(5.0), spent: Some(2.0), currency: Some("USD".into()), until: NOW + 1000 });
        cfg.apply(&UsageSet { clear_balance: true, ..base.clone() }, NOW).unwrap();
        assert!(cfg.balance_overrides().is_empty());
    }
}
