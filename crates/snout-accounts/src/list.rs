//! `accounts.toml`: the accounts added in Snout's terminal or in PiGit. Each
//! has a name, a provider, a base URL and a model. Keys stay in the system keyring, or in
//! `keys.toml` on a computer without one, under the account's id, never in
//! this file.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use snout_primitives::SecretString;

use crate::folder;

const HEADER: &str = "# Accounts added in Snout's /accounts or in PiGit. Keys are kept in the system keyring, \
or in keys.toml on a computer without one, under each account's id, not in this file.\n\n";

/// One account: a key of a provider, with what its owner calls it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedAccount {
    /// It never changes, so a session and an agent name the account by it.
    pub id: String,
    /// What its owner calls it: a name of its own among its provider's.
    pub name: String,
    /// `anthropic`, `openai`, `gemini`, `openrouter`, `qwen` or
    /// `openai-compatible`.
    pub provider: String,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The key's last four characters, the only part of it that is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending: Option<String>,
    /// How many models the key reached when it was last asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models: Option<u32>,
    /// When it was last asked, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<u64>,
    /// What another version of Snout or PiGit wrote, which is kept as it is.
    #[serde(flatten)]
    pub other: toml::Table,
}

#[derive(Default, Serialize, Deserialize)]
struct AccountsFile {
    #[serde(default, rename = "account", skip_serializing_if = "Vec::is_empty")]
    accounts: Vec<SavedAccount>,
}

/// The saved accounts. A missing file has none; a file Snout cannot read is an
/// error, so it is never overwritten by mistake.
pub fn load(path: &Path) -> Result<Vec<SavedAccount>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("read `{}`", path.display()));
        }
    };
    let file: AccountsFile =
        toml::from_str(&text).with_context(|| format!("read `{}`", path.display()))?;
    Ok(file.accounts)
}

/// Change the saved accounts under a lock, so two Snout windows do not lose
/// each other's changes.
pub fn update<T>(
    path: &Path,
    change: impl FnOnce(&mut Vec<SavedAccount>) -> Result<T>,
) -> Result<T> {
    let parent = path
        .parent()
        .context("Snout accounts directory is required")?;
    fs::create_dir_all(parent)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut accounts = load(path)?;
    let value = change(&mut accounts)?;
    let body = toml::to_string_pretty(&AccountsFile { accounts })?;
    folder::save(path, format!("{HEADER}{body}").as_bytes())?;
    Ok(value)
}

/// The last characters of a key, by which its owner knows it again. A key too
/// short to keep the rest of it unknown has none.
pub fn ending(key: &SecretString) -> String {
    let characters: Vec<char> = key.expose().chars().collect();
    match characters.len() {
        0..=8 => String::new(),
        count => characters[count - 4..].iter().collect(),
    }
}

impl SavedAccount {
    /// The account has a new key: what was found with the one before it is
    /// forgotten.
    pub fn key_replaced(&mut self, key: &SecretString) {
        self.ending = Some(ending(key));
        self.models = None;
        self.checked = None;
    }
}

/// The accounts' file in Snout's settings folder.
pub fn accounts_path() -> Option<PathBuf> {
    folder::config_directory().map(|folder| folder.join("accounts.toml"))
}

/// Whether another account of `provider` than `except` is called `name`,
/// whatever its case. Two providers can each have a Work.
pub fn name_taken(
    accounts: &[SavedAccount],
    provider: &str,
    name: &str,
    except: Option<&str>,
) -> bool {
    accounts.iter().any(|account| {
        Some(account.id.as_str()) != except
            && account.provider == provider
            && account.name.trim().eq_ignore_ascii_case(name.trim())
    })
}

/// A new account id: `acc_` and six hex digits, unused in `taken`.
pub fn new_id(taken: &[SavedAccount]) -> String {
    loop {
        let id = format!("acc_{:06x}", rand::random::<u32>() & 0x00ff_ffff);
        if !taken.iter().any(|account| account.id == id) {
            return id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_round_trip_without_keys_and_ids_stay_unique() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("accounts.toml");
        assert!(load(&path)?.is_empty());
        let id = update(&path, |accounts| {
            let id = new_id(accounts);
            accounts.push(SavedAccount {
                id: id.clone(),
                name: "Local vLLM".to_owned(),
                provider: "openai-compatible".to_owned(),
                base_url: "http://127.0.0.1:8000/v1".to_owned(),
                model: Some("llama-4-scout".to_owned()),
                ..SavedAccount::default()
            });
            Ok(id)
        })?;
        assert!(id.starts_with("acc_") && id.len() == 10);
        let text = fs::read_to_string(&path)?;
        assert!(text.starts_with("# Accounts added in Snout"));
        assert!(text.contains("[[account]]"));
        assert!(!text.to_ascii_lowercase().contains("key ="));
        let accounts = load(&path)?;
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].name, "Local vLLM");
        assert_ne!(new_id(&accounts), id);

        update(&path, |accounts| {
            accounts.retain(|account| account.id != id);
            Ok(())
        })?;
        assert!(load(&path)?.is_empty());

        fs::write(&path, "not = [toml")?;
        assert!(load(&path).is_err());
        Ok(())
    }

    #[test]
    fn what_another_version_wrote_stays_through_a_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("accounts.toml");
        fs::write(
            &path,
            "[[account]]\nid = \"acc_1\"\nname = \"Work\"\nprovider = \"qwen\"\n\
             base_url = \"https://a.example/v1\"\nlater = \"kept\"\n",
        )?;
        update(&path, |accounts| {
            accounts[0].name = "Client".to_owned();
            accounts[0].ending = Some("x4Kd".to_owned());
            Ok(())
        })?;
        let accounts = load(&path)?;
        assert_eq!(accounts[0].name, "Client");
        assert_eq!(accounts[0].ending.as_deref(), Some("x4Kd"));
        assert_eq!(accounts[0].other["later"].as_str(), Some("kept"));
        Ok(())
    }

    #[test]
    fn a_name_is_an_account_s_own_within_its_provider() {
        let account = |id: &str, provider: &str| SavedAccount {
            id: id.to_owned(),
            name: "Work".to_owned(),
            provider: provider.to_owned(),
            ..SavedAccount::default()
        };
        let accounts = [account("acc_1", "qwen"), account("acc_2", "anthropic")];
        assert!(name_taken(&accounts, "qwen", " work ", None));
        assert!(!name_taken(&accounts, "qwen", "Work", Some("acc_1")));
        assert!(!name_taken(&accounts, "gemini", "Work", None));
    }
}
