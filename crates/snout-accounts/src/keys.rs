//! Where a key is kept, and under what name.

use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use keyring::v1::{Entry, Error};
use snout_primitives::{SecretString, sha256_hex};
use url::{Host, Url};

use crate::key_file;

const SERVICE: &str = "io.github.pigitdev.snout.provider";
/// Where keys are that were saved while Snout was called AGK.
const SERVICE_BEFORE: &str = "io.github.pigitdev.agk.provider";
/// The longest key that is kept.
pub const MAX_KEY_BYTES: usize = 4096;
const UNAVAILABLE: &str = "System keyring is unavailable. Unlock it or use the provider's environment variable or --env-file.";

/// Where Snout saves keys on this computer: the system keyring, or its own
/// key file when the computer has no keyring, such as a server over SSH.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyPlace {
    Keyring,
    File(PathBuf),
}

impl KeyPlace {
    /// A computer without a keyring has no keyring service to connect to, so
    /// the keyring library never sets up its store. A keyring that is only
    /// locked still counts as there.
    pub fn here() -> Result<Self> {
        if Entry::store_status().is_ok() {
            Ok(Self::Keyring)
        } else {
            key_file::path().map(Self::File).context(UNAVAILABLE)
        }
    }

    /// How the place is named to a person.
    pub fn describe(&self) -> String {
        match self {
            Self::Keyring => "the system keyring".to_owned(),
            Self::File(path) => format!("`{}`", path.display()),
        }
    }
}

/// Snout credentials belong to a provider and the endpoint that receives them.
pub struct Scope(String);

impl Scope {
    /// The key of a provider's own account at `endpoint`, or `None` where a
    /// key must not be sent: it goes over HTTPS, or to this computer alone.
    /// `provider` is the word before the slash in its models' ids.
    pub fn endpoint(provider: &str, endpoint: &str) -> Option<Self> {
        let url = Url::parse(endpoint).ok()?;
        let host = url.host()?;
        let loopback = match host {
            Host::Ipv4(ip) => ip.is_loopback(),
            Host::Ipv6(ip) => ip.is_loopback(),
            Host::Domain(_) => false,
        };
        if !(url.scheme() == "https" || url.scheme() == "http" && loopback)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let fingerprint = sha256_hex(url.as_str().trim_end_matches('/').as_bytes());
        Some(Self(format!("{provider}:{fingerprint}")))
    }

    /// The key of an account added in the terminal, under its own id, so two
    /// accounts on one endpoint keep separate keys.
    pub fn account(id: &str) -> Option<Self> {
        let hex = id.strip_prefix("acc_")?;
        (!hex.is_empty() && hex.len() <= 32 && hex.chars().all(|ch| ch.is_ascii_hexdigit()))
            .then(|| Self(format!("account:{id}")))
    }

    fn entry(&self, service: &str) -> Result<Entry> {
        Entry::new(service, &self.0).map_err(|_| anyhow::anyhow!(UNAVAILABLE))
    }

    /// The key, if one is kept.
    pub fn load(&self) -> Result<Option<SecretString>> {
        let key = match KeyPlace::here()? {
            KeyPlace::Keyring => match found(self.entry(SERVICE)?.get_password())? {
                Some(key) => Some(key),
                None => found(self.entry(SERVICE_BEFORE)?.get_password())?,
            }
            .map(SecretString::new),
            KeyPlace::File(path) => key_file::load(&path, &self.0)?,
        };
        if let Some(key) = &key {
            ensure!(
                valid_key(key.expose()),
                "The saved API key is invalid. Replace it in /accounts or with snout auth set."
            );
        }
        Ok(key)
    }

    /// Save the key, and say where it went.
    pub fn save(&self, key: &SecretString) -> Result<KeyPlace> {
        ensure!(
            valid_key(key.expose()),
            "Enter a single API key without whitespace."
        );
        let place = KeyPlace::here()?;
        match &place {
            KeyPlace::Keyring => {
                self.entry(SERVICE)?
                    .set_password(key.expose())
                    .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
                // The key this one replaces. One that stays is never read again,
                // and goes when this one is removed.
                let _ = self.entry(SERVICE_BEFORE)?.delete_credential();
            }
            KeyPlace::File(path) => key_file::save(path, &self.0, key)?,
        }
        Ok(place)
    }

    /// Remove the key. Says whether there was one.
    pub fn remove(&self) -> Result<bool> {
        match KeyPlace::here()? {
            KeyPlace::Keyring => {
                let before = found(self.entry(SERVICE_BEFORE)?.delete_credential())?;
                let now = found(self.entry(SERVICE)?.delete_credential())?;
                Ok(before.or(now).is_some())
            }
            KeyPlace::File(path) => key_file::remove(&path, &self.0),
        }
    }
}

/// What the keyring answered, or `None` when it has no such entry.
fn found<T>(answer: std::result::Result<T, Error>) -> Result<Option<T>> {
    match answer {
        Ok(value) => Ok(Some(value)),
        Err(Error::NoEntry) => Ok(None),
        Err(_) => bail!(UNAVAILABLE),
    }
}

/// Whether `key` is one word of a length a key has.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY_BYTES
        && key
            .chars()
            .all(|ch| !ch.is_whitespace() && !ch.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_providers_and_custom_endpoints() {
        let scope = |provider: &str, endpoint: &str| Scope::endpoint(provider, endpoint).unwrap().0;
        let builtin = scope("openai", "https://api.openai.com/v1");
        assert_eq!(builtin, scope("openai", "https://API.OPENAI.COM:443/v1/"));
        assert_ne!(builtin, scope("openrouter", "https://api.openai.com/v1"));
        assert_ne!(builtin, scope("openai", "https://api.openai.com/v2"));
        assert_ne!(builtin, scope("openai", "https://other.example/v1"));
    }

    #[test]
    fn rejects_unsupported_endpoints_without_storing_their_details() {
        let scope = |endpoint| Scope::endpoint("gemini", endpoint);
        for url in [
            "http://api.example/v1",
            "file:///api",
            "https://user:secret@api.example/v1",
            "https://api.example/v1?token=secret",
            "https://api.example/v1#token",
        ] {
            assert!(scope(url).is_none());
        }
        assert!(scope("http://127.0.0.1:1234/v1").is_some());
        assert!(scope("http://[::1]:1234/v1").is_some());
    }

    #[test]
    fn an_account_s_key_is_under_its_own_id_alone() {
        assert_eq!(
            Scope::account("acc_7f3c9e").unwrap().0,
            "account:acc_7f3c9e"
        );
        for id in ["acc_", "qwen:abc", "acc_zz"] {
            assert!(Scope::account(id).is_none(), "{id}");
        }
    }
}
