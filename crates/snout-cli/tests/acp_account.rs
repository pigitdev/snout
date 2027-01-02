//! `snout acp --account` starts on an account of `accounts.toml`, or says why
//! it cannot.

#![cfg(not(target_arch = "wasm32"))]

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn acp(config: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_snout"))
        .arg("acp")
        .args(arguments)
        .env("SNOUT_CONFIG_DIR", config)
        .env("SNOUT_CACHE_DIR", config)
        .env("SNOUT_MODELS_DEV", "0")
        // A provider's own variables never reach an account.
        .env("OPENAI_COMPATIBLE_BASE_URL", "not a url")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn a_session_starts_on_an_account_by_its_id_or_its_name() {
    let config = tempfile::tempdir().unwrap();
    std::fs::write(
        config.path().join("accounts.toml"),
        "[[account]]\nid = \"acc_7f3c9e\"\nname = \"Local\"\n\
         provider = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
         model = \"llama\"\n",
    )
    .unwrap();
    for name in ["acc_7f3c9e", "local"] {
        let answer = acp(config.path(), &["--account", name]);
        let said = String::from_utf8_lossy(&answer.stderr);
        assert!(answer.status.success(), "{name}: {said}");
    }
    let gone = acp(config.path(), &["--account", "acc_000000"]);
    assert!(!gone.status.success());
    let said = String::from_utf8_lossy(&gone.stderr);
    assert!(said.contains("Local (acc_7f3c9e)"), "{said}");
    let both = acp(
        config.path(),
        &["--account", "local", "--provider", "openai"],
    );
    assert!(!both.status.success());
}
