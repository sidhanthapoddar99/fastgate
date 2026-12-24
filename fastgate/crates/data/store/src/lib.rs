//! Owns the `~/.fastgate` home folder: where it is, its layout, its `VERSION`, the project IDs, the
//! case keys, the folders of the run graphs, the run logs and the checkout lock.

#[cfg(any(test, feature = "test-home"))]
mod account;
mod case_key;
pub mod checkout_lock;
pub mod fault;
pub mod first_use;
mod home;
mod layout;
mod locate;
pub mod logs;
mod project;
pub mod run_graphs;
pub mod version;

pub use case_key::CaseKeys;
pub use home::{Home, PROJECT_ID_FILE, entry_dir};
pub use layout::{Area, CacheShare, Kind, VERSION_FILE};
pub use locate::{
    DEFAULT_DIR, DEFAULT_TEXT, Located, Source, downloads, locate, locate_from, user_home,
};
pub use project::{MAX_LEN as MAX_PROJECT_ID_LEN, ProjectId, is_named};
pub use version::{OLDEST_USABLE, STATE_FORMAT, Version};
