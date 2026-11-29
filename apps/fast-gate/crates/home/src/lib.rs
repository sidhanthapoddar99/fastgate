//! Owns the `~/.fastgate` home folder: where it is, its layout, its `VERSION`, atomic writes and the
//! SQLite store.

pub mod atomic;
mod home;
mod layout;
mod locate;
mod project;
mod status;
pub mod store;
mod version;

pub use home::Home;
pub use layout::{Area, Kind, VERSION_FILE};
pub use locate::{DEFAULT_DIR, DEFAULT_TEXT, HOME_ENV, Located, Source, locate, locate_from};
pub use project::ProjectId;
pub use status::{Entry, State, Status, StoreInfo, StoreState, status};
pub use store::{Reader, STORE_GENERATION, Schema, Store};
pub use version::{OLDEST_USABLE, STATE_FORMAT, Version};
