//! `ship` with `action: "ready"` or `"merge"`: a draft becomes ready for
//! review, or the pull request goes into its base branch, once the person
//! allowed exactly that.

use std::path::Path;

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use snout_agent::ship::{CheckState, PullLink, ShipAction, ShipCommit, ShipReport};

use super::forge::{CheckRun, Gh};
use crate::tools::session::redact_text;

/// How the commits go into the base branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    /// A merge commit.
    Merge,
    /// One commit for all of them.
    Squash,
    /// Each commit, on top of the base branch.
    Rebase,
}

impl MergeMethod {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }

    pub(super) fn flag(self) -> &'static str {
        match self {
            Self::Merge => "--merge",
            Self::Squash => "--squash",
            Self::Rebase => "--rebase",
        }
    }
}

/// The ways a repository lets the person merge, and the one it starts with.
#[derive(Clone, Debug)]
pub(crate) struct MergeWays {
    pub allowed: Vec<MergeMethod>,
    pub usual: Option<MergeMethod>,
}

impl MergeWays {
    fn choose(&self, asked: Option<MergeMethod>) -> Result<MergeMethod> {
        if let Some(asked) = asked {
            if self.allowed.contains(&asked) {
                return Ok(asked);
            }
            let allowed: Vec<_> = self.allowed.iter().map(|way| way.word()).collect();
            bail!(
                "This repository doesn't allow {}. It allows: {}",
                asked.word(),
                allowed.join(", ")
            );
        }
        self.usual
            .filter(|usual| self.allowed.contains(usual))
            .or_else(|| self.allowed.first().copied())
            .context("GitHub names no way to merge into this repository")
    }
}

/// An open pull request, as the step would find it.
#[derive(Clone, Debug)]
pub(crate) struct OpenPull {
    pub link: PullLink,
    pub title: String,
    pub branch: String,
    pub base: String,
    pub head: String,
    /// `OPEN`, `MERGED` or `CLOSED`.
    pub state: String,
    pub conflicts: bool,
    pub approved: bool,
    pub checks: Vec<CheckRun>,
}

/// What the person is asked to allow.
#[derive(Clone, Debug)]
pub(crate) struct PullStep {
    pub pull: OpenPull,
    /// How it is merged, or `None` when it only becomes ready.
    pub method: Option<MergeMethod>,
}

impl PullStep {
    /// Read pull request `number`, or the one of the branch checked out.
    pub(crate) async fn read(
        gh: &Gh,
        workspace: &Path,
        action: ShipAction,
        number: Option<u64>,
        method: Option<MergeMethod>,
    ) -> Result<Self> {
        let pull = gh.find_pull(workspace, number).await?;
        let number = pull.link.number;
        if pull.state != "OPEN" {
            bail!("#{number} is already {}", pull.state.to_lowercase());
        }
        if action != ShipAction::Merge {
            if !pull.link.draft {
                bail!("#{number} is already ready for review");
            }
            return Ok(Self { pull, method: None });
        }
        if pull.conflicts {
            bail!(
                "#{number} conflicts with `{}`. Resolve that first",
                pull.base
            );
        }
        let ways = gh.merge_ways(workspace, &pull.link).await?;
        Ok(Self {
            method: Some(ways.choose(method)?),
            pull,
        })
    }

    /// Names all of it, so that what happens is what the person allowed.
    pub(crate) fn seal(&self) -> String {
        snout_primitives::sha256_hex(
            format!(
                "{}\0{}\0{}\0{}\0{}",
                self.pull.link.url,
                self.pull.head,
                self.pull.base,
                self.pull.link.draft,
                self.method.map_or("ready", MergeMethod::word),
            )
            .as_bytes(),
        )
    }

    /// `2 passed · 1 failed: CI / test · 1 running: lint`
    pub(crate) fn checks(&self) -> String {
        let of = |state: CheckState| {
            self.pull
                .checks
                .iter()
                .filter(|check| check.state == state)
                .map(|check| check.name.as_str())
                .collect::<Vec<_>>()
        };
        let mut parts = Vec::new();
        let passed = of(CheckState::Passed).len();
        if passed > 0 {
            parts.push(format!("{passed} passed"));
        }
        for (state, word) in [
            (CheckState::Failed, "failed"),
            (CheckState::Running, "running"),
        ] {
            let names = of(state);
            if !names.is_empty() {
                parts.push(format!("{} {word}: {}", names.len(), names.join(", ")));
            }
        }
        if parts.is_empty() {
            return "none reported".to_owned();
        }
        parts.join(" · ")
    }

    pub(crate) async fn take(self, gh: &Gh, workspace: &Path) -> Result<ShipReport> {
        let OpenPull { link, .. } = &self.pull;
        let was_draft = link.draft;
        if was_draft {
            gh.make_ready(workspace, link).await?;
        }
        let mut report = ShipReport {
            action: if self.method.is_some() {
                ShipAction::Merge
            } else {
                ShipAction::Ready
            },
            branch: self.pull.branch.clone(),
            base: Some(self.pull.base.clone()),
            new_branch: false,
            passed: true,
            checks: Vec::new(),
            commit: Some(ShipCommit {
                id: self.pull.head.clone(),
                subject: self.pull.title.clone(),
            }),
            files: Vec::new(),
            left_out: Vec::new(),
            pull_request: Some(PullLink {
                draft: false,
                ..link.clone()
            }),
            already_open: true,
            note: None,
            title: self.pull.title.clone(),
            body: String::new(),
        };
        let Some(method) = self.method else {
            return Ok(report);
        };
        let merged = async {
            gh.merge_pull(workspace, link, &self.pull.head, method)
                .await?;
            gh.pull_state(workspace, link).await
        }
        .await;
        match merged {
            Ok(state) if state == "MERGED" => {}
            // A merge queue takes it from here.
            Ok(_) => {
                report.passed = false;
                report.note = Some("GitHub took the request and hasn't merged it yet".to_owned());
            }
            Err(error) => {
                let why = redact_text(&format!("{error:#}"));
                report.passed = false;
                report.note = Some(if was_draft {
                    format!("Marked ready for review, but not merged: {why}")
                } else {
                    format!("Not merged: {why}")
                });
            }
        }
        Ok(report)
    }
}
