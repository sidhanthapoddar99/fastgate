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
pub use locate::{DEFAULT_DIR, HOME_ENV, Located, Source, locate, locate_from};
pub use project::ProjectId;
pub use status::{Entry, Status, status};
pub use store::Store;
pub use version::STATE_FORMAT;

/// The home's results. A diagnostic is large, so it travels boxed.
pub type Result<T> = std::result::Result<T, Box<fast_gate_diag::Diagnostic>>;
