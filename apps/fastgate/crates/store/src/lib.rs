//! Owns the `~/.fastgate` home folder: where it is, its layout, its `VERSION`, atomic writes and the
//! SQLite store, including timing history.

pub mod atomic;
#[cfg(unix)]
mod cargo_root;
mod case_key;
mod fault;
mod first_use;
pub mod flock;
mod home;
mod layout;
mod locate;
pub mod logs;
mod project;
pub mod regular;
mod status;
pub mod store;
pub mod timings;
pub mod tui_file;
mod version;

#[cfg(unix)]
pub use cargo_root::CargoRootIdentity;
pub use case_key::CaseKeys;
pub use fastgate_diag::file;
pub use home::{Home, PROJECT_ID_FILE, entry_dir};
pub use layout::{Area, CacheShare, Kind, VERSION_FILE};
pub use locate::{DEFAULT_DIR, DEFAULT_TEXT, HOME_ENV, Located, Source, locate, locate_from};
pub use project::{MAX_LEN as MAX_PROJECT_ID_LEN, ProjectId};
pub use status::{Entry, State, Status, StoreInfo, StoreState, VersionState, status};
pub use store::{Reader, STORE_GENERATION, Schema, Store};
pub use version::{OLDEST_USABLE, STATE_FORMAT, Version};
