// SPDX-License-Identifier: MPL-2.0
// Copyright (c) SuperiorSoft LLC
//! `infantry space` (BUILD-ROOT-2): how much disk the build root uses, per top-level folder (a ticket's `<ticket8>`
//! folder, `cargo-target`, `tmp` ...), in total, and the cap (`paths.buildRoot.maxGb`). Read-only: it deletes nothing.

use super::args::Parsed;
use super::conn::Envelope;
use super::{CmdResult, Command, Ctx, Getenv, Needs};
use serde_json::Value;

/// The daemon walks the build root, so the answer can take a while on a big one.
const ANSWER_TIMEOUT_MS: u64 = 600_000;

fn validate(p: &Parsed, _: Getenv) -> Option<String> {
    p.args.is_empty().then_some(()).map_or_else(|| Some("usage: infantry space".into()), |_| None)
}

fn gb(bytes: u64) -> String {
    format!("{:.2} GB", bytes as f64 / 1_073_741_824.0)
}

/// The report text for the daemon's answer; pure, so it is tested.
pub fn render(r: &Value) -> Vec<String> {
    if let Some(e) = r["error"].as_str() {
        return vec![format!("no build root: {e}")];
    }
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let (total, cap) = (n(&r["totalBytes"]), n(&r["capBytes"]));
    let mut out = vec![format!("build root: {}", r["root"].as_str().unwrap_or(""))];
    for row in r["rows"].as_array().cloned().unwrap_or_default() {
        out.push(format!("  {:>10}  {}", gb(n(&row["bytes"])), row["name"].as_str().unwrap_or("")));
    }
    let cap_text = if cap == 0 { "no cap".to_string() } else { format!("cap {} (paths.buildRoot.maxGb)", gb(cap)) };
    out.push(format!("total: {} of {cap_text}{}", gb(total), if r["overCap"].as_bool().unwrap_or(false) { "  OVER THE CAP" } else { "" }));
    out
}

fn run(ctx: &mut Ctx, _p: &Parsed) -> CmdResult {
    let answer = ctx.stream().request_within(&Envelope::new("worktrees", "space"), "worktree", "the build space report", true, ANSWER_TIMEOUT_MS)?;
    let r: Value = serde_json::from_str(&answer.data).map_err(|e| format!("unreadable space answer: {e}"))?;
    for l in render(&r) {
        ctx.out(l);
    }
    Ok(0)
}

pub static SPACE: Command = Command { name: "space", needs: Needs::Stream, validate, run };

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_report_shows_each_folder_the_total_and_the_cap() {
        let r = json!({"root":"C:/OS/Dev/work/build-root","totalBytes":3_221_225_472u64,"capBytes":32_212_254_720u64,"overCap":false,"rows":[
            {"name":"cargo-target","bytes":2_147_483_648u64,"ticket":null},{"name":"6b539306","bytes":1_073_741_824u64,"ticket":"ticket-6b539306"}]});
        let t = render(&r).join("\n");
        assert!(t.contains("2.00 GB  cargo-target") && t.contains("1.00 GB  6b539306"), "{t}");
        assert!(t.contains("total: 3.00 GB of cap 30.00 GB (paths.buildRoot.maxGb)"), "{t}");
        assert!(!t.contains("OVER"), "{t}");
    }

    #[test]
    fn over_the_cap_and_no_root_are_said_plainly() {
        let over = json!({"root":"r","totalBytes":2_147_483_648u64,"capBytes":1_073_741_824u64,"overCap":true,"rows":[]});
        assert!(render(&over).join("\n").contains("OVER THE CAP"));
        assert!(render(&json!({"error":"no build root: x"}))[0].starts_with("no build root:"));
    }
}
