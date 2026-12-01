// SPDX-License-Identifier: Apache-2.0
// Copyright (c) SuperiorSoft LLC
//! What the harness asks the runner to start: the terminal type an interactive claude is told it draws in, and the
//! permission wiring of each tool-approval mode.
//!
//! The failure behind "new agent: thinking, then failed": a daemon the desktop app starts has no `TERM`, a claude that
//! inherited that drew ASCII glyphs (`>` for `❯`), and the harness could not read its folder-trust menu.
//!
//! APPROVAL-ASK-1: with `toolApproval.mode=ask` a worker's Bash call ran with no card. The cause was not the wiring (the
//! tests below pin it) but claude itself: it runs its built-in read-only commands (`echo`, `ls`, `pwd`, `cat`, `git status`,
//! `node -v` ...) in its default permission mode (the one ask uses) without opening a permission dialog, so the
//! `PermissionRequest` hook is never called for them and no card exists. A command that needs a dialog (a write, a
//! redirect, `mkdir`, `node -e`) does reach the hook. To check ask mode live, use one of those, never `echo`.

use crate::common::FakeProbe;
use infantry_harness::{ApprovalMode, Harness, HookTarget, LaunchPlan, LaunchRequest};
use infantry_harness_claude::{ClaudeHarness, TERM_ENV, TERM_VALUE};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

fn harness() -> ClaudeHarness {
    ClaudeHarness::for_host(Arc::new(FakeProbe::with_home("/home/dev")))
}

fn request() -> LaunchRequest {
    LaunchRequest::new(PathBuf::from("/work"))
}

/// Every TERM value the process is started with.
fn term(plan: &LaunchPlan) -> Vec<&str> {
    plan.spec.env.iter().filter(|(k, _)| k.eq_ignore_ascii_case(TERM_ENV)).map(|(_, v)| v.as_str()).collect()
}

#[test]
fn an_interactive_claude_is_told_which_terminal_it_draws_in() {
    let plan = harness().launch(&request()).unwrap();
    assert!(plan.spec.pty.is_some(), "it runs in a pseudo-terminal");
    assert_eq!(term(&plan), vec![TERM_VALUE], "set by the harness, not left to whatever the daemon was started from");
}

#[test]
fn the_terminal_is_set_even_when_the_daemon_has_none_to_inherit() {
    // A process the desktop app started has no TERM; the harness's own value is what the child gets, and nothing removes it.
    let mut req = request();
    req.env_remove.push(TERM_ENV.into());
    let plan = harness().launch(&req).unwrap();
    assert_eq!(term(&plan), vec![TERM_VALUE]);
}

#[test]
fn a_terminal_the_request_names_is_kept() {
    let mut req = request();
    req.env.push(("term".into(), "screen-256color".into()));
    let plan = harness().launch(&req).unwrap();
    assert_eq!(term(&plan), vec!["screen-256color"], "one TERM, the caller's");
}

#[test]
fn a_headless_claude_has_no_terminal() {
    let mut req = request();
    req.prompt = Some("hi".into());
    let plan = harness().headless().launch(&req).unwrap();
    assert!(plan.spec.pty.is_none());
    assert!(term(&plan).is_empty());
}

const HOOK_URL: &str = "http://127.0.0.1:41999/hook/s1";

/// A request as the daemon's driver builds it for a session: its approval mode and the hook channel opened on the runner.
fn approval(mode: ApprovalMode) -> LaunchRequest {
    let mut req = request();
    req.prompt = Some("hi".into()); // a headless launch carries its turn
    req.approval = mode;
    req.hooks = Some(HookTarget { url: HOOK_URL.into(), events_file: "/work/events".into() });
    req
}

/// The value after `flag` in the process arguments.
fn after<'a>(plan: &'a LaunchPlan, flag: &str) -> Option<&'a str> {
    plan.spec.args.iter().position(|a| a == flag).and_then(|i| plan.spec.args.get(i + 1)).map(String::as_str)
}

/// The `--settings` JSON of a launch.
fn settings(plan: &LaunchPlan) -> Value {
    serde_json::from_str(after(plan, "--settings").expect("a --settings value")).expect("--settings is JSON")
}

/// The urls of the http hooks registered for `event` in the `--settings` JSON.
fn http_hooks(settings: &Value, event: &str) -> Vec<String> {
    settings["hooks"][event]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| group["hooks"].as_array().into_iter().flatten())
        .filter(|hook| hook["type"] == "http")
        .filter_map(|hook| hook["url"].as_str().map(String::from))
        .collect()
}

#[test]
fn ask_starts_claude_with_its_dialogs_on_and_the_hook_that_turns_them_into_cards() {
    for (kind, h) in [("interactive", harness()), ("headless", harness().headless())] {
        let plan = h.launch(&approval(ApprovalMode::Ask)).unwrap();
        let s = settings(&plan);
        assert_eq!(after(&plan, "--permission-mode"), Some("default"), "{kind}: claude asks for what it does not allow itself");
        assert_eq!(http_hooks(&s, "PermissionRequest"), vec![HOOK_URL], "{kind}: a dialog reaches the host, which opens the card");
        assert_eq!(after(&plan, "--allowedTools"), None, "{kind}: nothing is allow-listed behind the owner's back");
        assert!(s.get("skipDangerousModePermissionPrompt").is_none(), "{kind}: no bypass");
        assert!(!plan.spec.args.iter().any(|a| a.contains("dangerously")), "{kind}: no skip-permissions flag");
    }
}

#[test]
fn every_mode_but_allow_all_keeps_the_permission_hook_and_allow_all_alone_bypasses_the_dialogs() {
    for (mode, permission_mode) in [
        (ApprovalMode::Deny, "dontAsk"),
        (ApprovalMode::Ask, "default"),
        (ApprovalMode::AllowEdits, "acceptEdits"),
        (ApprovalMode::AllowAll, "bypassPermissions"),
        // PLAN-MODE-1: claude's own plan mode; the permission hook still answers (and refuses) whatever it would ask.
        (ApprovalMode::Plan, "plan"),
    ] {
        let plan = harness().launch(&approval(mode)).unwrap();
        let s = settings(&plan);
        let bypass = mode == ApprovalMode::AllowAll;
        assert_eq!(after(&plan, "--permission-mode"), Some(permission_mode), "{mode:?}");
        assert_eq!(http_hooks(&s, "PermissionRequest").is_empty(), bypass, "{mode:?}: only a bypass has no dialog to answer");
        assert_eq!(s.get("skipDangerousModePermissionPrompt").is_some(), bypass, "{mode:?}");
    }
}

/// The browser token sign-in the app offers (`claude setup-token`) and the variable the stored token reaches Claude Code through.
#[test]
fn claude_declares_the_token_sign_in_the_app_shows() {
    use infantry_harness::{Harness, Probe};
    use infantry_harness_claude::{ClaudeHarness, OAUTH_TOKEN_ENV};
    struct Token;
    impl Probe for Token {
        fn env(&self, name: &str) -> Option<String> {
            (name == OAUTH_TOKEN_ENV).then(|| "sk-ant-oat01-x".to_string())
        }
        fn home(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn read_to_string(&self, _: &std::path::Path) -> Option<String> {
            None
        }
        fn exists(&self, _: &std::path::Path) -> bool {
            false
        }
    }
    let c = ClaudeHarness::default().credential().expect("claude declares a credential");
    assert_eq!(c.token_env, "CLAUDE_CODE_OAUTH_TOKEN");
    assert_eq!(&c.token_argv[1..], ["setup-token"]);
    assert_eq!(c.env, "ANTHROPIC_API_KEY");
    assert!(c.login_code_urls.iter().all(|u| u.starts_with("https://") && u.contains("/oauth/code/callback")) && !c.login_code_urls.is_empty(), "claude declares the page that shows its login code");
    // A stored token (the daemon's probe puts it under that variable) counts as signed in, with no credentials file.
    assert!(ClaudeHarness::default().sign_in_problem(&Token).is_none());
}

#[test]
fn a_token_launch_marks_the_first_run_setup_done_and_keeps_the_rest_of_the_config() {
    use infantry_harness::Probe;
    use infantry_harness_claude::{prepare_onboarding, CONFIG_DIR_ENV, OAUTH_TOKEN_ENV};
    let dir = std::env::temp_dir().join(format!("infantry-claude-onb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    struct P(std::path::PathBuf);
    impl Probe for P {
        fn env(&self, n: &str) -> Option<String> {
            (n == CONFIG_DIR_ENV).then(|| self.0.display().to_string())
        }
        fn home(&self) -> Option<std::path::PathBuf> {
            None
        }
        fn read_to_string(&self, p: &std::path::Path) -> Option<String> {
            std::fs::read_to_string(p).ok()
        }
        fn exists(&self, p: &std::path::Path) -> bool {
            p.exists()
        }
    }
    let probe = P(dir.clone());
    let token = vec![(OAUTH_TOKEN_ENV.to_string(), "sk-ant-oat01-x".to_string())];
    std::fs::write(dir.join(".claude.json"), r#"{"theme":"dark"}"#).unwrap();
    assert!(prepare_onboarding(&token, &probe));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join(".claude.json")).unwrap()).unwrap();
    assert_eq!((v["hasCompletedOnboarding"].as_bool(), v["theme"].as_str()), (Some(true), Some("dark")));
    assert!(!prepare_onboarding(&token, &probe), "already done: not rewritten");
    // A login by the CLI's own credentials file (no token), an empty config: the flag and a theme are seeded.
    std::fs::write(dir.join(".claude.json"), "{}").unwrap();
    std::fs::write(dir.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"x"}}"#).unwrap();
    assert!(prepare_onboarding(&[], &probe));
    std::fs::write(dir.join(".claude.json"), "{}").unwrap();
    std::fs::remove_file(dir.join(".credentials.json")).unwrap();
    assert!(prepare_onboarding(&[], &probe), "fresh runner, no login: still seeded so the login step is reachable");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join(".claude.json")).unwrap()).unwrap();
    assert_eq!((v["hasCompletedOnboarding"].as_bool(), v["theme"].as_str()), (Some(true), Some("dark")));
    std::fs::write(dir.join(".claude.json"), r#"{"hasCompletedOnboarding":true}"#).unwrap();
    assert!(prepare_onboarding(&token, &probe), "onboarding flag without a theme still opens the picker: theme seeded");
    std::fs::write(dir.join(".claude.json"), "not json").unwrap();
    assert!(!prepare_onboarding(&token, &probe), "a file it cannot parse is left alone");
    let _ = std::fs::remove_dir_all(&dir);
}

/// RR-VIS: a subscription login (only the OAuth credentials file, no env) counts as signed in, and the harness says where it lives;
/// an API key alone counts too and is named; nothing at all is not signed in.
#[test]
fn subscription_file_or_api_key_counts_as_signed_in_and_names_its_source() {
    struct P {
        file: bool,
        key: bool,
    }
    impl infantry_harness::Probe for P {
        fn env(&self, n: &str) -> Option<String> {
            (self.key && n == "ANTHROPIC_API_KEY").then(|| "sk-test".to_string())
        }
        fn home(&self) -> Option<std::path::PathBuf> {
            Some("/data".into())
        }
        fn read_to_string(&self, p: &std::path::Path) -> Option<String> {
            (self.file && p.ends_with(".credentials.json")).then(|| "{\"claudeAiOauth\":{}}".to_string())
        }
        fn exists(&self, _: &std::path::Path) -> bool {
            self.file
        }
    }
    let h = ClaudeHarness::default();
    let sub = P { file: true, key: false };
    assert!(h.sign_in_problem(&sub).is_none());
    assert!(h.login_location(&sub).unwrap().ends_with(".credentials.json"));
    let key = P { file: false, key: true };
    assert!(h.sign_in_problem(&key).is_none());
    assert!(h.login_location(&key).unwrap().contains("ANTHROPIC_API_KEY"));
    let none = P { file: false, key: false };
    assert!(h.sign_in_problem(&none).is_some());
}
