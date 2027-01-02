//! Finds a newer fastgate among its releases and puts it in the place of the one installed. It
//! reads the releases with `curl`, as the installer script does, and changes nothing until the
//! new program has been checked against the release's SHA256SUMS and has started once.

mod checked;
mod fetch;
mod find;
mod install;
mod installed;
mod look;
mod manager;
mod placed;
mod record;
mod source;
#[cfg(all(test, unix))]
mod testing;

pub use checked::Checked;
pub use find::Release;
pub use install::{install, sweep_aside};
pub use installed::Installed;
pub use look::Look;
pub use manager::Manager;
pub use placed::{Placed, placed, version_of};
pub use source::{Download, SELF_INSTALLS, Source};
