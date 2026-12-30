use std::ffi::OsString;

use serde_json::{Value, json};
use snout_agent::config::PolicyConfigSection;
use snout_agent::{PolicyEvaluator, ToolMode};
use snout_core::ToolCall;

use super::*;
use crate::tools::process::ProcessRunTool;

fn policy(command_mode: Option<ToolMode>) -> PolicyEvaluator {
    PolicyEvaluator::new(
        PolicyConfigSection {
            command_mode,
            ..Default::default()
        },
        crate::tools::builtin_tool_specs(),
    )
}

fn call(changes: Value) -> ToolCall {
    let mut args = json!({
        "command": ["gh", "pr", "merge", "7"],
        "sandbox_permissions": "require_escalated",
        "justification": "Do you want to merge #7?",
    });
    for (key, value) in changes.as_object().into_iter().flatten() {
        args[key] = value.clone();
    }
    ToolCall::new("1", PROCESS_RUN_TOOL_ID, args)
}

fn words(text: &str) -> Vec<String> {
    text.split(' ').map(str::to_owned).collect()
}

#[test]
fn leaving_the_sandbox_asks_even_where_commands_run_unasked() {
    for mode in [None, Some(ToolMode::Allow), Some(ToolMode::Ask)] {
        let decided = escalation(&policy(mode), None, &call(json!({"grant": "made up"})));
        let Some(Escalated::Ask {
            reason,
            detail,
            args,
            rule,
        }) = decided
        else {
            panic!("{mode:?} asks");
        };
        assert_eq!(reason, "outside the sandbox: Do you want to merge #7?");
        assert!(detail.get("grant").is_none(), "{detail}");
        assert_ne!(args["grant"], "made up");
        assert_eq!(rule, None);
    }
    let denied = escalation(&policy(Some(ToolMode::Deny)), None, &call(json!({})));
    assert!(matches!(denied, Some(Escalated::Block(_))));
    let unexplained = call(json!({"justification": " "}));
    assert!(matches!(
        escalation(&policy(None), None, &unexplained),
        Some(Escalated::Block(why)) if why.contains("justification")
    ));
    let confined = call(json!({"sandbox_permissions": "use_default"}));
    assert_eq!(escalation(&policy(None), None, &confined), None);
}

#[test]
fn a_rule_covers_what_starts_with_it_and_nothing_more() {
    let state = tempfile::tempdir().unwrap();
    let rules = CommandRules::new(state.path().join("command-rules.json"));
    let decide = |changes: Value| escalation(&policy(None), Some(&rules), &call(changes)).unwrap();
    let offered = |changes: Value| match decide(changes) {
        Escalated::Ask { rule, .. } => rule,
        decided => panic!("{decided:?}"),
    };
    let rule = json!(["gh", "pr", "merge"]);
    assert_eq!(
        offered(json!({"prefix_rule": rule})),
        Some(words("gh pr merge"))
    );
    // A rule for another command isn't what the person is looking at.
    assert_eq!(offered(json!({"prefix_rule": ["gh", "repo"]})), None);

    rules.allow(&words("gh pr merge")).unwrap();
    let runs = |changes: Value| matches!(decide(changes), Escalated::Run(_));
    assert!(runs(json!({})));
    assert!(runs(
        json!({"command": ["bash", "-lc", "gh pr merge 7 && gh pr merge '8'"]})
    ));
    assert!(runs(
        json!({"command": ["gh pr merge 7 --rebase"], "shell": true})
    ));
    for command in [
        "gh pr merge 7 && rm -rf x",
        "gh pr merge 7 | sh",
        "gh pr merge 7 & rm x",
        "gh pr merge 7; rm x",
        "gh pr merge $(rm x)",
        "gh pr merge \"$(rm x)\"",
        "gh pr merge `rm x`",
        "gh pr merge 7 > ~/.bashrc",
        "gh pr merge 7\nrm x",
        "GH_HOST=evil gh pr merge 7",
        "gh pr merge 'unclosed",
        "gh pr merger",
        "gh pr",
    ] {
        assert!(
            !runs(json!({"command": [command], "shell": true})),
            "{command}"
        );
    }
    assert!(!runs(json!({"env": {"GH_HOST": "evil"}})));
    assert!(!runs(json!({"command": ["./gh", "pr", "merge", "7"]})));

    // A project that has commands reviewed still does.
    let reviewed = escalation(&policy(Some(ToolMode::Ask)), Some(&rules), &call(json!({})));
    assert!(matches!(reviewed, Some(Escalated::Ask { rule: None, .. })));
}

#[test]
fn a_rule_that_would_allow_anything_is_never_offered() {
    for rule in [
        "gh",
        "git -c",
        "python3 run.py",
        "python3.13 -c",
        "/usr/bin/env gh",
        "bash -c",
        "sudo apt",
        "rm -rf",
        "node build.js",
    ] {
        assert!(!may_be_rule(&words(rule)), "{rule}");
    }
    assert!(!may_be_rule(&["gh".to_owned(), "pr merge".to_owned()]));
    for rule in ["gh pr view", "cargo test", "git push"] {
        assert!(may_be_rule(&words(rule)), "{rule}");
    }
}

fn input(script: &str) -> ProcessRunInput {
    serde_json::from_value(json!({
        "command": [script], "shell": true, "timeout_ms": 10_000,
        "sandbox_permissions": "require_escalated", "justification": "May I?",
    }))
    .expect("a call")
}

#[tokio::test]
async fn only_the_call_that_was_allowed_leaves_the_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let tool = ProcessRunTool::new(dir.path()).unwrap().with_shell(true);
    let mut forged = input("echo hi");
    forged.escalation.grant = Some("made up".to_owned());
    for refused in [input("echo hi"), forged] {
        let error = tool.run(refused).await.unwrap_err();
        assert_eq!(error.kind(), "tool_policy");
    }
    let mut allowed = input("echo hi");
    allowed.grant();
    assert_eq!(tool.run(allowed.clone()).await.unwrap().exit_code, Some(0));
    allowed.command = vec!["echo something else".to_owned()];
    assert_eq!(tool.run(allowed).await.unwrap_err().kind(), "tool_policy");
}

#[tokio::test]
async fn an_allowed_command_has_the_persons_environment_but_no_provider_key() {
    let dir = tempfile::tempdir().unwrap();
    let env = [
        ("HOME", "/home/person"),
        ("GH_TOKEN", "theirs"),
        ("ANTHROPIC_API_KEY", "snouts"),
        ("PATH", "/usr/bin:/bin"),
    ];
    let env = env.map(|(name, value)| (OsString::from(name), OsString::from(value)));
    let tool = ProcessRunTool::new(dir.path())
        .unwrap()
        .with_shell(true)
        .with_person_env(PersonEnv::new(env));
    let script = "echo \"$HOME|$GH_TOKEN|$ANTHROPIC_API_KEY|$GIT_TERMINAL_PROMPT\"";
    let mut allowed = input(script);
    allowed.grant();
    let output = tool.run(allowed).await.unwrap();
    assert_eq!(output.stdout.text.trim(), "/home/person|theirs||0");

    let mut confined = input(script);
    confined.escalation = Escalation::default();
    let output = tool.run(confined).await.unwrap();
    assert_eq!(output.stdout.text.trim(), "|||");
}
