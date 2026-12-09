//! Running work in an isolation unit. Only this module knows how a platform holds a process tree:
//! its backends, the unit a lease or a target runs in, how a unit is stopped and when it is shown
//! empty, and what this host's backend declares it can enforce.

pub mod handle;
pub mod host;
pub mod phase;
pub mod spec;
pub mod stop;
pub mod types;
mod unit;

#[cfg(target_os = "linux")]
pub mod group;
#[cfg(target_os = "linux")]
pub mod systemd;

#[cfg(target_os = "linux")]
pub use unit::Claim;
pub use unit::{CreateFault, HoldEvidence, Unit, UnitCheck};

use crate::capabilities::Kind;
#[cfg(target_os = "linux")]
use spec::UnitSpec;

/// The closed set of backends. A match that misses one fails to compile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    #[cfg(target_os = "linux")]
    Systemd(systemd::Driver),
    #[cfg(target_os = "linux")]
    Group(group::Driver),
}

impl Backend {
    pub const fn kind(&self) -> Kind {
        match *self {
            #[cfg(target_os = "linux")]
            Self::Systemd(_) => Kind::Systemd,
            #[cfg(target_os = "linux")]
            Self::Group(_) => Kind::Group,
        }
    }

    #[cfg(target_os = "linux")]
    /// Makes a unit, inside `parent` when given, and calls `record` with what names it before
    /// anything can run in it. A spec part the backend cannot apply refuses the unit.
    pub fn create(
        &self,
        parent: Option<&Unit>,
        spec: &UnitSpec,
        record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
    ) -> Result<Unit, CreateFault> {
        match *self {
            Self::Systemd(_) => unit::create_slice(parent, spec, record),
            Self::Group(_) => unit::create_group(parent, spec),
        }
    }
}
