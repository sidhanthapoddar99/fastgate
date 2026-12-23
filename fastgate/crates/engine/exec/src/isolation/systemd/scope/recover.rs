//! Retiring the slice a scratch record names, once its run is gone. The slice is stopped through
//! its claim, and the record stays unless a proof shows that it holds no process. A record this
//! build would not write is kept and its slice is never stopped or signalled. A record whose name
//! systemd must refuse goes before anything is read, because no unit by that name can exist. One
//! whose start was never confirmed goes when systemd says that it has no such slice.

use super::fault::{Fault, Kind};
use super::{RetirementError, SliceClaim, client, manager, name, stop_object};
use rustix::fd::OwnedFd;
use std::path::PathBuf;
use std::time::Instant;

/// Retires the slice a scratch `record` names, or says why not and what kind of reason it is.
pub(crate) fn recover(run: &str, record: &str) -> Result<(), Fault> {
    recover_with(run, record, client::default_deadline(), stop_object)
}

pub(super) fn recover_with(
    run: &str,
    record: &str,
    deadline: Instant,
    stop: impl FnOnce(&str, &OwnedFd, Instant) -> Result<(), RetirementError>,
) -> Result<(), Fault> {
    let unchecked = |why: &str| Fault::new(Kind::Unchecked, why);
    let claim: SliceClaim = serde_json::from_str(record)
        .map_err(|_| unchecked("scratch has no verified runner slice ownership claim"))?;
    if claim.logical() != run {
        return Err(unchecked("scratch contains a claim for another run"));
    }
    let own = name::slice_unit(None, &name::component('r', run));
    let parents = parents(claim.name(), &own, run.starts_with("tool_"))
        .ok_or_else(|| unchecked("scratch contains an invalid scope name"))?;
    if claim.never_created() {
        return Ok(());
    }
    let manager = manager::manager_dir().map_err(|why| Fault::new(Kind::Unchecked, why))?;
    let dir = manager.join(parents).join(claim.name());
    match claim.recover(&dir, deadline, stop) {
        Err(kept) if kept.kind == Kind::Unconfirmed && claim.start_is_over(&dir, deadline) => {
            Ok(())
        }
        done => done,
    }
}

/// The folders systemd nests slice `name` in, one for each hyphen-separated prefix of its parent,
/// for a standalone, leased or target slice. A tool serving a resource
/// can live directly under a run in either a lease or a gate's test rung.
fn parents(name: &str, own: &str, tool: bool) -> Option<PathBuf> {
    let mut folders = PathBuf::new();
    if name == own {
        return Some(folders);
    }
    let parent = name.strip_suffix(&format!("-{own}"))?;
    let mut end = 0;
    let mut last = "";
    for part in parent.split('-') {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        if part.is_empty() || !part.bytes().all(plain) {
            return None;
        }
        end += part.len();
        folders.push(format!("{}.slice", &parent[..end]));
        end += 1;
        last = part;
    }
    let valid_parent = |part: &str| name::is_component(part, 'q') || name::is_component(part, 't');
    let in_run = tool
        && name::is_component(last, 'r')
        && parent.rsplit('-').nth(1).is_some_and(valid_parent);
    (in_run || valid_parent(last)).then_some(folders)
}

#[cfg(test)]
mod tests;
