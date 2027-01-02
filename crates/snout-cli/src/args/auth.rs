use std::io::{self, IsTerminal, Read};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand, ValueEnum};
use snout::server::SecretString;
pub(super) use snout_accounts::{KeyPlace, Scope};
use snout_accounts::{MAX_KEY_BYTES, valid_key};
use zeroize::Zeroizing;

use super::{ProviderArg, ProviderEnvFile, read_provider_env_file};

/// The key of a provider's own account at `endpoint`.
pub(super) fn scope(provider: ProviderArg, endpoint: &str) -> Option<Scope> {
    provider.env_prefix()?;
    Scope::endpoint(provider.model_namespace(), endpoint)
}

/// The key of a provider's own account at the endpoint `env` configures.
pub(super) fn configured_scope(provider: ProviderArg, env: &ProviderEnvFile) -> Option<Scope> {
    let configured = provider.configured_base_url(env);
    scope(
        provider,
        configured
            .as_deref()
            .or_else(|| provider.default_base_url())?,
    )
}

#[derive(Debug, Args)]
pub(super) struct AuthArgs {
    /// Read the selected provider's endpoint from a dotenv-style file.
    #[arg(long, global = true, value_name = "PATH")]
    env_file: Option<PathBuf>,
    #[command(subcommand)]
    command: AuthCommand,
}

#[derive(Debug, Subcommand)]
enum AuthCommand {
    /// Save or replace an API key read from standard input.
    Set { provider: ProviderArg },
    /// Show whether a key is saved for each provider's configured endpoint.
    Status { provider: Option<ProviderArg> },
    /// Remove the API key saved for a provider's configured endpoint.
    Remove { provider: ProviderArg },
}

pub(super) async fn run(args: AuthArgs) -> Result<()> {
    tokio::task::spawn_blocking(move || execute(args)).await?
}

fn execute(args: AuthArgs) -> Result<()> {
    let scope = |provider: ProviderArg| -> Result<Option<Scope>> {
        let prefix = provider
            .env_prefix()
            .context("This provider does not use an API key")?;
        let env = read_provider_env_file(args.env_file.as_deref(), prefix)?;
        Ok(configured_scope(provider, &env))
    };
    let require_scope = |provider| {
        scope(provider)?.context("Set a valid HTTPS provider endpoint before saving a key (HTTP loopback is also supported).")
    };
    match args.command {
        AuthCommand::Set { provider } => {
            let scope = require_scope(provider)?;
            let key = read_key()?;
            let place = scope.save(&key)?;
            println!(
                "{} key saved in {}",
                provider.model_namespace(),
                place.describe()
            );
        }
        AuthCommand::Remove { provider } => {
            let status = if require_scope(provider)?.remove()? {
                format!("key removed from {}", KeyPlace::here()?.describe())
            } else {
                "no saved key".to_owned()
            };
            println!("{}  {status}", provider.model_namespace());
        }
        AuthCommand::Status { provider } => {
            let providers = provider.map_or_else(
                || {
                    ProviderArg::value_variants()
                        .iter()
                        .copied()
                        .filter(|provider| provider.env_prefix().is_some())
                        .collect()
                },
                |provider| vec![provider],
            );
            let saved = format!("Saved in {}", KeyPlace::here()?.describe());
            for provider in providers {
                let status = match scope(provider)? {
                    None => "Configure a supported HTTPS endpoint",
                    Some(scope) => match scope.load()? {
                        Some(_) => saved.as_str(),
                        None => "No saved key",
                    },
                };
                println!("{}  {status}", provider.model_namespace());
            }
        }
    }
    Ok(())
}

fn read_key() -> Result<SecretString> {
    let input = io::stdin();
    ensure!(
        !input.is_terminal(),
        "Use /accounts for masked entry, or pipe the API key to snout auth set."
    );
    let mut raw = Zeroizing::new(String::with_capacity(MAX_KEY_BYTES + 3));
    input
        .lock()
        .take((MAX_KEY_BYTES + 3) as u64)
        .read_to_string(&mut raw)
        .map_err(|_| anyhow::anyhow!("Could not read an API key from standard input"))?;
    let key = raw.trim_end_matches(['\r', '\n']);
    ensure!(
        raw.len() <= MAX_KEY_BYTES + 2 && valid_key(key),
        "Enter a single API key without whitespace."
    );
    Ok(SecretString::new(key))
}
