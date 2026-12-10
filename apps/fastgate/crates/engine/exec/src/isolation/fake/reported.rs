//! A unit's limits and evidence as a report reads them, for a test that renders reports: the
//! limits the imitated OS reports for a spec, read back as a made unit reads them, with no unit
//! made, no process started and nothing about the calling process changed.

use super::{Driver, state};
use crate::capabilities::{Applied, CapEvent, Evidence, Proof};
use crate::isolation::spec::UnitSpec;

/// The limits a unit `driver` made for `spec` would read back from what its OS reports.
pub fn applied(driver: &Driver, spec: &UnitSpec) -> std::io::Result<Applied> {
    let id = super::unit::next_id();
    let dir = state::make(id)?;
    let reported = driver.report(id, spec);
    let applied = reported.map(|()| driver.read_back(spec, &dir));
    state::remove(id);
    applied
}

/// The evidence a unit of `driver`'s profile shows once retired to `retirement`, after `cap`
/// and with `escaped` processes seen leaving its group.
pub fn evidence(driver: &Driver, retirement: Proof, cap: CapEvent, escaped: u32) -> Evidence {
    let declared = driver.declared();
    Evidence {
        peak: declared.peak.1,
        polite_stop: declared.polite_stop,
        escape: declared.escape,
        retirement,
        cap,
        escaped,
    }
}
