//! The accounts of model providers that Snout and PiGit share: `accounts.toml`
//! in Snout's settings folder, and the keys, which are in the system keyring
//! or, on a computer without one, in `keys.toml` beside it. Both programs read
//! and change them through this crate alone, each change under a lock.
#![cfg(not(target_arch = "wasm32"))]

mod folder;
mod key_file;
mod keys;
mod list;
pub mod names;
mod places;

pub use folder::{config_directory, save};
pub use keys::{KeyPlace, MAX_KEY_BYTES, Scope, valid_key};
pub use list::{SavedAccount, accounts_path, ending, load, name_taken, new_id, update};
pub use places::{ALIBABA, Place, is_interactive_only, place_at};
