//! Retiring the slice a scratch record names, once its run is gone. A record stays unless a proof
//! shows its slice holds no process. A slice this build can address is stopped through its claim.
//! A slice named in a shape only an older build wrote is never stopped or signalled: its record
//! goes only when systemd and the cgroup tree both show that its recorded activation has ended.
//! A record whose name systemd must refuse goes before anything is read, because no unit by that
//! name can exist.

use super::claim::missing_until;
use super::fault::{Fault, Kind};
use super::{SliceClaim, clean, client, inactive_without_job, manager, name, stop_object};
use rustix::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// What systemd is asked about a slice this build cannot address: enough to tell that the unit
/// has no activation, no queued job and no cgroup.
const ENDED_FIELDS: &[&str] = &[
    "LoadState",
    "ActiveState",
    "Job",
    "InvocationID",
    "ControlGroupId",
];

/// Retires the slice a scratch `record` names, or says why not and what kind of reason it is.
pub(crate) fn recover(run: &str, record: &str) -> Result<(), Fault> {
    let deadline = client::default_deadline();
    recover_with(run, record, deadline, |object, pin, parent| {
        stop_object(object, pin, parent, deadline)
    })
}

pub(super) fn recover_with(
    run: &str,
    record: &str,
    deadline: Instant,
    stop: impl FnOnce(&str, &OwnedFd, &Path) -> Result<(), String>,
) -> Result<(), Fault> {
    let unchecked = |why: &str| Fault::new(Kind::Unchecked, why);
    let claim: SliceClaim = serde_json::from_str(record)
        .map_err(|_| unchecked("scratch has no verified runner slice ownership claim"))?;
    let name = claim.name();
    let own = match claim.logical() {
        Some(logical) if logical == run => name::slice_unit(None, &name::component('r', run)),
        None => format!("fastgate_{}.slice", clean(run)),
        Some(_) => return Err(unchecked("scratch contains a claim for another run")),
    };
    let parent = match name == own {
        true => None,
        false => Some(
            encoded_parent(name, &own)
                .ok_or_else(|| unchecked("scratch contains an invalid scope name"))?,
        ),
    };
    if claim.never_created() {
        return Ok(());
    }
    match parent {
        None => claim.recover(&manager_dir()?.join(name), deadline, stop),
        Some(parent) if addressable(parent) => {
            claim.recover(&slice_dir(manager_dir()?, parent, name), deadline, stop)
        }
        Some(parent) => ended(&claim, parent, deadline),
    }
}

fn manager_dir() -> Result<PathBuf, Fault> {
    manager::manager_dir().map_err(|why| Fault::new(Kind::Unchecked, why))
}

/// A slice in a shape only an older build wrote is read, never stopped. Its record goes when
/// systemd confirmed its creation, systemd now reports its unit with no activation, job or cgroup,
/// and the cgroup folder its name encodes is gone: the recorded activation has then ended, and no
/// process can stay in a cgroup that no longer exists. An unconfirmed one stays, because a lost
/// reply could still create it on this boot.
fn ended(claim: &SliceClaim, parent: &str, deadline: Instant) -> Result<(), Fault> {
    let name = claim.name();
    if !claim.bound() {
        let why = format!(
            "runner slice {name} was named by an older fastgate and its creation was never confirmed"
        );
        return Err(Fault::new(Kind::OldShape, why));
    }
    let unchecked = |why| Fault::new(Kind::Unchecked, why);
    let mut systemctl = super::manager_command("systemctl");
    let fields =
        client::properties(&mut systemctl, name, ENDED_FIELDS, deadline).map_err(unchecked)?;
    let dir = slice_dir(manager_dir()?, parent, name);
    let missing = missing_until(&dir, deadline).map_err(unchecked)?;
    judge_ended(name, &fields, missing)
}

/// The verdict on a bound slice this build cannot address, from systemd's `fields` and whether its
/// cgroup folder is `missing`, read after them.
fn judge_ended(name: &str, fields: &str, missing: bool) -> Result<(), Fault> {
    if !missing {
        let why = format!(
            "runner slice {name}, named by an older fastgate, still has its cgroup, and this \
             fastgate cannot stop it"
        );
        return Err(Fault::new(Kind::Running, why));
    }
    if inactive_without_job(fields) {
        return Ok(());
    }
    let why = format!(
        "systemd does not report runner slice {name}, named by an older fastgate, inactive with \
         no job and no cgroup"
    );
    Err(Fault::new(Kind::Unchecked, why))
}

/// The parent of slice `name` when it is `own` nested under a well-formed slice name: parts of
/// letters, digits and underscores, joined by the hyphens systemd reads as nesting.
fn encoded_parent<'a>(name: &'a str, own: &str) -> Option<&'a str> {
    name.strip_suffix(&format!("-{own}")).filter(|stem| {
        stem.split('-').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    })
}

/// Whether this build makes `parent`, so it may act on a slice under it: a legacy `fastgate_`
/// slice or a queue component.
fn addressable(parent: &str) -> bool {
    parent
        .rsplit('-')
        .next()
        .is_some_and(|part| part.starts_with("fastgate_") || name::is_component(part, 'q'))
}

/// The cgroup folder of slice `name` under `parent`, as systemd nests it: one folder for each
/// hyphen-separated prefix of the parent.
fn slice_dir(mut dir: PathBuf, parent: &str, name: &str) -> PathBuf {
    for (index, byte) in parent.bytes().enumerate() {
        if byte == b'-' {
            dir.push(format!("{}.slice", &parent[..index]));
        }
    }
    dir.push(format!("{parent}.slice"));
    dir.join(name)
}

#[cfg(test)]
mod tests;
