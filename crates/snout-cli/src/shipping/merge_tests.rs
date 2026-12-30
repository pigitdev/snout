use anyhow::Result;
use serde_json::{Value, json};
use snout_agent::ship::{SHIP_TOOL, ShipAction};
use snout_agent::{PolicyEvaluator, ToolMode, ToolProfile, config::PolicyConfigSection};
use snout_core::ToolCall;

use super::fixture::Fixture;
use super::{MergeMethod, PullStep, gate};
use crate::recipes::Gate;

/// `work` is pushed, and its pull request is a draft.
async fn drafted() -> Result<Fixture> {
    let repo = Fixture::new().await?;
    repo.git(&["push", "-q", "origin", "work"]).await?;
    repo.view(json!({"isDraft": true, "statusCheckRollup": [
        {"name": "lint", "status": "COMPLETED", "conclusion": "SUCCESS"},
        {"name": "test", "workflowName": "CI", "status": "IN_PROGRESS"},
    ]}))?;
    repo.tell(
        "repo.json",
        &json!({"mergeCommitAllowed": false, "squashMergeAllowed": true,
            "rebaseMergeAllowed": true, "viewerDefaultMergeMethod": "REBASE"})
        .to_string(),
    )?;
    Ok(repo)
}

/// Decide a call where the project lets every command run.
async fn decide(repo: &Fixture, args: Value) -> Gate {
    let policy = PolicyEvaluator::new(
        PolicyConfigSection {
            command_mode: Some(ToolMode::Allow),
            ..Default::default()
        },
        crate::tools::builtin_tool_specs(),
    );
    let call = ToolCall::new("1", SHIP_TOOL, args);
    let auto = Some(ToolProfile::Auto);
    gate(&policy, auto, &repo.workspace, None, &repo.gh(), &call).await
}

async fn merge_step(repo: &Fixture) -> Result<PullStep> {
    PullStep::read(&repo.gh(), &repo.workspace, ShipAction::Merge, None, None).await
}

#[tokio::test]
async fn a_merge_always_asks_and_says_what_goes_where() -> Result<()> {
    let repo = drafted().await?;
    let asked = json!({"action": "merge", "seal": "made up"});
    let Gate::Ask {
        detail,
        args,
        reason,
        ..
    } = decide(&repo, asked.clone()).await
    else {
        panic!("a merge asks");
    };
    assert_eq!(reason, "mark it ready, then merge it into main");
    assert_eq!(detail["pull_request"], "#7 Do the work");
    assert_eq!(detail["into"], "main");
    assert_eq!(detail["method"], "rebase");
    assert_eq!(detail["checks"], "1 passed · 1 running: CI / test");
    assert!(detail.get("not_the_commit_here").is_none(), "{detail}");
    assert_eq!(args["seal"], json!(merge_step(&repo).await?.seal()));
    let calls = repo.told("calls");
    assert!(!calls.contains("pr ready") && !calls.contains("pr merge"));

    // A commit that is only here is pointed out; one that is out asks anew.
    repo.git(&["commit", "-q", "--allow-empty", "-m", "More"])
        .await?;
    let Gate::Ask { detail, .. } = decide(&repo, asked.clone()).await else {
        panic!("a merge asks");
    };
    assert!(detail["not_the_commit_here"].is_string(), "{detail}");
    repo.git(&["push", "-q", "origin", "work"]).await?;
    assert_ne!(args["seal"], json!(merge_step(&repo).await?.seal()));

    let blocked = |args: Value| {
        let repo = &repo;
        async move {
            match decide(repo, args).await {
                Gate::Block(why) => why,
                _ => panic!("that can't happen"),
            }
        }
    };
    let why = blocked(json!({"action": "merge", "method": "merge"})).await;
    assert!(why.contains("It allows: squash, rebase"), "{why}");
    let why = blocked(json!({"action": "merge", "method": "admin"})).await;
    assert!(why.contains("merge, squash or rebase"), "{why}");
    repo.view(json!({"mergeable": "CONFLICTING"}))?;
    assert!(blocked(asked.clone()).await.contains("conflicts"));
    repo.view(json!({"state": "MERGED"}))?;
    assert!(blocked(asked).await.contains("already merged"));
    repo.view(json!({}))?;
    let why = blocked(json!({"action": "ready"})).await;
    assert!(why.contains("already ready"), "{why}");
    Ok(())
}

#[tokio::test]
async fn a_merge_makes_a_draft_ready_and_takes_only_the_commit_allowed() -> Result<()> {
    let repo = drafted().await?;
    let head = repo.git(&["rev-parse", "HEAD"]).await?;
    let report = merge_step(&repo)
        .await?
        .take(&repo.gh(), &repo.workspace)
        .await?;
    assert!(report.passed, "{report:?}");
    assert_eq!(report.action, ShipAction::Merge);
    let url = "https://github.com/o/r/pull/7";
    let calls = repo.told("calls");
    let ready = calls.find(&format!("pr ready {url}\n"));
    let merge = calls.find(&format!(
        "pr merge {url} --rebase --match-head-commit {head}\n"
    ));
    assert!(ready.is_some() && ready < merge, "{calls}");
    assert!(!calls.contains("--admin"));
    Ok(())
}

#[tokio::test]
async fn a_refused_merge_says_why_and_what_was_done() -> Result<()> {
    let repo = drafted().await?;
    repo.tell("refuses", "the base branch policy prohibits the merge")?;
    let step = PullStep::read(
        &repo.gh(),
        &repo.workspace,
        ShipAction::Merge,
        Some(7),
        Some(MergeMethod::Squash),
    )
    .await?;
    let report = step.take(&repo.gh(), &repo.workspace).await?;
    assert!(!report.passed);
    let note = report.note.unwrap_or_default();
    assert!(note.starts_with("Marked ready for review, but not merged"));
    assert!(note.contains("base branch policy"), "{note}");
    Ok(())
}

#[tokio::test]
async fn ready_only_makes_the_draft_ready() -> Result<()> {
    let repo = drafted().await?;
    let Gate::Ask { reason, .. } = decide(&repo, json!({"action": "ready", "pull": 7})).await
    else {
        panic!("it asks");
    };
    assert_eq!(reason, "mark the pull request ready for review");
    let (gh, root) = (repo.gh(), &repo.workspace);
    let step = PullStep::read(&gh, root, ShipAction::Ready, Some(7), None).await?;
    let report = step.take(&gh, root).await?;
    assert_eq!(report.action, ShipAction::Ready);
    let calls = repo.told("calls");
    assert!(calls.contains("pr ready") && !calls.contains("pr merge"));
    Ok(())
}
