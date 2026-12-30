//! Commands that run outside the sandbox, as Codex does it: the model asks
//! with `sandbox_permissions: "require_escalated"` and says why, and the
//! person allows that one command, or every command that starts the same way.
//! It then runs as the person would run it, with their files, network,
//! environment and logins.
//!
//! The model's arguments are never enough. Snout signs the call once it was
//! allowed, and the tool runs nothing outside the sandbox without that.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use snout_agent::{PolicyDecision, PolicyEvaluator, ToolMode};
use snout_core::ToolCall;

use super::{PROCESS_RUN_TOOL_ID, ProcessRunInput};
use crate::trust_file::TrustFile;

/// Keys Snout pays its own models with. No command gets them.
const PROVIDER_KEYS: [&str; 9] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "DASHSCOPE_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "OPENAI_API_KEY",
    "OPENAI_COMPATIBLE_API_KEY",
    "OPENROUTER_API_KEY",
    "QWEN_API_KEY",
];

/// Programs that run whatever they are given, or destroy, so that a rule for
/// one would allow anything.
const NO_RULES: [&str; 36] = [
    "ash",
    "awk",
    "bash",
    "bun",
    "busybox",
    "chmod",
    "chown",
    "cmd",
    "dash",
    "dd",
    "deno",
    "doas",
    "env",
    "eval",
    "exec",
    "fish",
    "ksh",
    "lua",
    "mkfs",
    "nice",
    "node",
    "nodejs",
    "nohup",
    "osascript",
    "perl",
    "php",
    "pwsh",
    "rm",
    "ruby",
    "setsid",
    "sh",
    "sudo",
    "tclsh",
    "timeout",
    "xargs",
    "zsh",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SandboxPermissions {
    /// Run in the sandbox.
    #[default]
    UseDefault,
    /// Ask the person to run this command outside the sandbox.
    RequireEscalated,
}

/// What a call of `process.run` asks beyond the sandbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Escalation {
    /// Where the command runs. Use `require_escalated` for one that needs
    /// the user's logins, the network, or files outside the workspace.
    #[serde(default)]
    pub sandbox_permissions: SandboxPermissions,
    /// Only with `require_escalated`: a short question that asks the user to
    /// allow it, such as "Do you want to push this branch to GitHub?"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// Only with `require_escalated`: the first words of the command, which
    /// the user can allow for good, such as ["gh", "pr", "view"]. Keep it
    /// narrow, and leave it out for a destructive command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_rule: Option<Vec<String>>,
    /// Snout's own word that this call was allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    grant: Option<String>,
}

impl ProcessRunInput {
    pub(super) fn escalates(&self) -> bool {
        self.escalation.sandbox_permissions == SandboxPermissions::RequireEscalated
    }

    /// Whether Snout allowed exactly this call.
    pub(super) fn is_granted(&self) -> bool {
        self.escalation.grant.is_some() && self.escalation.grant == self.signature()
    }

    fn signature(&self) -> Option<String> {
        static KEY: OnceLock<[u8; 32]> = OnceLock::new();
        let mut signed = KEY.get_or_init(rand::random).to_vec();
        let mut call = self.clone();
        call.escalation.grant = None;
        signed.extend(serde_json::to_vec(&call).ok()?);
        Some(snout_primitives::sha256_hex(&signed))
    }

    #[cfg(test)]
    pub(super) fn grant(&mut self) {
        self.escalation.grant = self.signature();
    }
}

/// What to do with a call that asks to leave the sandbox.
#[derive(Debug, PartialEq)]
pub(crate) enum Escalated {
    Block(String),
    /// A rule of the person's allows it.
    Run(Value),
    Ask {
        reason: String,
        detail: Value,
        args: Value,
        /// The rule the person may add with their answer.
        rule: Option<Vec<String>>,
    },
}

/// Decide a call that asks to leave the sandbox, or `None` for any other
/// call. Letting commands run unasked, in a project's policy or in Auto,
/// covers what the sandbox confines and nothing outside it. `rules` are left
/// out where the person's rules don't apply.
pub(crate) fn escalation(
    policy: &PolicyEvaluator,
    rules: Option<&CommandRules>,
    call: &ToolCall,
) -> Option<Escalated> {
    if call.tool_id != PROCESS_RUN_TOOL_ID
        || call.args["sandbox_permissions"] != "require_escalated"
    {
        return None;
    }
    if let PolicyDecision::Deny { reason } = policy.evaluate_call(call) {
        return Some(Escalated::Block(reason));
    }
    let mut input = match serde_json::from_value::<ProcessRunInput>(call.args.clone()) {
        Ok(input) => input,
        Err(error) => return Some(Escalated::Block(format!("The call doesn't read: {error}"))),
    };
    let why = input.escalation.justification.as_deref().map(str::trim);
    let Some(why) = why.filter(|why| !why.is_empty()) else {
        return Some(Escalated::Block(
            "`require_escalated` needs a `justification`: a short question that asks the user to \
             allow the command"
                .to_owned(),
        ));
    };
    let reason = format!("outside the sandbox: {}", why.replace('\n', " "));

    // A project that has every command reviewed keeps that.
    let reviews = policy
        .spec(&call.tool_id)
        .is_some_and(|spec| policy.explicit_mode(spec) == Some(ToolMode::Ask));
    let rules = rules.filter(|_| !reviews);
    let known = rules.map(CommandRules::read).unwrap_or_default();
    let commands = simple_commands(&input).unwrap_or_default();
    let covered = |offered: Option<&[String]>| {
        !commands.is_empty()
            && commands.iter().all(|command| {
                known
                    .iter()
                    .map(Vec::as_slice)
                    .chain(offered)
                    .any(|rule| command.starts_with(rule))
            })
    };
    let allowed = covered(None);
    let rule = input
        .escalation
        .prefix_rule
        .clone()
        .filter(|rule| rules.is_some() && may_be_rule(rule) && covered(Some(rule)));

    input.escalation.grant = input.signature();
    let args = match serde_json::to_value(&input) {
        Ok(args) => args,
        Err(error) => return Some(Escalated::Block(error.to_string())),
    };
    if allowed {
        return Some(Escalated::Run(args));
    }
    let mut detail = call.args.clone();
    if let Some(detail) = detail.as_object_mut() {
        for asked in ["grant", "justification", "prefix_rule"] {
            detail.remove(asked);
        }
    }
    Some(Escalated::Ask {
        reason,
        detail,
        args,
        rule,
    })
}

/// Whether `rule` is narrow enough to allow for good.
fn may_be_rule(rule: &[String]) -> bool {
    let [program, first, ..] = rule else {
        return false;
    };
    let name = Path::new(program)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(program);
    // `python3.13` and the like run scripts too.
    let interpreter = name.starts_with("python") || name.starts_with("pypy");
    !interpreter
        && !NO_RULES.contains(&name)
        && !first.starts_with('-')
        && rule
            .iter()
            .all(|word| !word.is_empty() && !word.contains(char::is_whitespace))
}

/// The commands a call runs, when it does nothing but run them. Rules cover
/// no call with an environment of its own, and no script with a redirection,
/// a substitution, a variable or a pattern.
fn simple_commands(input: &ProcessRunInput) -> Option<Vec<Vec<String>>> {
    if input.env.as_ref().is_some_and(|env| !env.is_empty()) || !input.secret_env.is_empty() {
        return None;
    }
    if input.shell == Some(true) {
        return split_script(&input.command.join(" "));
    }
    if let [shell, option, script] = input.command.as_slice()
        && matches!(shell.as_str(), "sh" | "bash" | "/bin/sh" | "/bin/bash")
        && matches!(option.as_str(), "-c" | "-lc")
    {
        return split_script(script);
    }
    Some(vec![input.command.clone()])
}

/// A script's commands, split at `&&`, `||`, `;` and `|`.
fn split_script(script: &str) -> Option<Vec<Vec<String>>> {
    let mut commands = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = script.trim().chars().peekable();
    while let Some(char) = chars.next() {
        match char {
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        char => word.push(char),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' | '\\' | '!' => return None,
                        char => word.push(char),
                    }
                }
            }
            ' ' | '\t' => words.extend(word.take()),
            ';' | '|' | '&' => {
                let twice = chars.next_if_eq(&char).is_some();
                if (char == '&' && !twice) || (char == ';' && twice) {
                    return None;
                }
                words.extend(word.take());
                commands.push(std::mem::take(&mut words));
            }
            '\n' | '\r' | '\\' | '$' | '`' | '<' | '>' | '(' | ')' | '{' | '}' | '*' | '?'
            | '[' | ']' | '~' | '#' | '!' => return None,
            char => word.get_or_insert_default().push(char),
        }
    }
    words.extend(word);
    commands.push(words);
    commands
        .iter()
        .all(|words| words.first().is_some_and(|first| !first.contains('=')))
        .then_some(commands)
}

/// The commands this person lets run outside the sandbox, by their first
/// words, in every workspace. The file is outside every repository, so none
/// can bring rules of its own.
#[derive(Clone, Debug)]
pub struct CommandRules {
    file: TrustFile,
}

impl CommandRules {
    pub fn new(path: PathBuf) -> Self {
        Self {
            file: TrustFile::new(path),
        }
    }

    pub(crate) fn allow(&self, rule: &[String]) -> Result<()> {
        self.file.change(|rules| {
            rules.insert(rule.join(" "), "allow".to_owned());
        })
    }

    /// The rules, or none when the file doesn't read: then Snout asks.
    fn read(&self) -> Vec<Vec<String>> {
        let rules = self.file.read().unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the command rules");
            Default::default()
        });
        rules
            .into_iter()
            .filter(|(_, decision)| decision == "allow")
            .map(|(rule, _)| rule.split_whitespace().map(str::to_owned).collect())
            .filter(|rule: &Vec<String>| !rule.is_empty())
            .collect()
    }
}

/// The environment Snout was started in, without the keys of its own.
#[derive(Clone)]
pub(super) struct PersonEnv(Arc<Vec<(OsString, OsString)>>);

impl PersonEnv {
    pub(super) fn read() -> Self {
        Self::new(std::env::vars_os())
    }

    pub(super) fn new(variables: impl IntoIterator<Item = (OsString, OsString)>) -> Self {
        Self(Arc::new(
            variables
                .into_iter()
                .filter(|(name, _)| !PROVIDER_KEYS.iter().any(|key| name == key))
                .collect(),
        ))
    }

    /// Add it to `command`, under what the command already sets.
    pub(super) fn give(&self, command: &mut std::process::Command) {
        let set: Vec<OsString> = command
            .get_envs()
            .map(|(name, _)| name.to_owned())
            .collect();
        for (name, value) in self.0.iter().filter(|(name, _)| !set.contains(name)) {
            command.env(name, value);
        }
        // Nobody can answer a prompt here.
        for (name, value) in [("GIT_TERMINAL_PROMPT", "0"), ("GH_PROMPT_DISABLED", "1")] {
            command.env(name, value);
        }
    }
}

impl std::fmt::Debug for PersonEnv {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "PersonEnv({} variables)", self.0.len())
    }
}

#[cfg(test)]
#[path = "escalate_tests.rs"]
mod tests;
