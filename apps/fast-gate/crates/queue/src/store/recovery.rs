//! The production runtime can vanish at logout. A second, per-user lock and small launch
//! records in the account's home survive it. A replacement runtime is published only once
//! the recorded trees are gone, under the same lock that protects their publication.

use super::{LaunchRecord, Presence, identity::admission::lock_until, io, no_runtime, read_small};
use crate::model::RunId;
use fast_gate_diag::Result;
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};
use std::fs::{DirBuilder, File};
use std::io::{Error, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) fn production_path() -> Result<Option<PathBuf>> {
    if super::private_queue() {
        return Ok(None);
    }
    let uid = rustix::process::geteuid().as_raw();
    let home = crate::bounded_io::with_deadline(move || {
        let output = std::process::Command::new("/usr/bin/getent")
            .args(["passwd", &uid.to_string()])
            .output()?;
        use std::os::unix::ffi::OsStrExt;
        let home = output.stdout.split(|&b| b == b':').nth(5);
        let home = home.map(|b| Path::new(std::ffi::OsStr::from_bytes(b)));
        match home {
            Some(path) if output.status.success() && path.is_absolute() => path.canonicalize(),
            _ => Err(Error::other("the account has no absolute home directory")),
        }
    })
    .map_err(|e| no_runtime(Path::new("/run/user"), &format!("queue recovery home: {e}")))?;
    Ok(Some(home.join(".fastgate-queue-recovery")))
}

pub(super) fn prepare(path: &Path) -> Result<File> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io(path, "created", &e)),
    }
    lock(path, Instant::now() + Duration::from_secs(10))
}

pub(super) fn lock(path: &Path, deadline: Instant) -> Result<File> {
    super::check_dir(path)?;
    super::local(path)?;
    let path = path.join("admit.lock");
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(&path)
        .map_err(|e| io(&path, "opened", &e))?;
    lock_until(&lock, &path, deadline)?;
    Ok(lock)
}

#[derive(Serialize, Deserialize)]
struct Saved {
    boot: String,
    run: RunId,
    record: LaunchRecord,
}

fn boot() -> Result<String> {
    let path = Path::new("/proc/sys/kernel/random/boot_id");
    crate::bounded_io::text(path)
        .map(|text| text.trim().to_owned())
        .map_err(|e| io(path, "read", &e))
}

fn record_path(folder: &Path, record: &LaunchRecord) -> Option<PathBuf> {
    let (pid, start) = record.supervisor?;
    Some(folder.join(format!("{pid}-{start}.json")))
}

pub(super) fn publish(folder: &Path, run: &RunId, record: &LaunchRecord) -> Result<()> {
    let path = record_path(folder, record)
        .ok_or_else(|| io(folder, "written", &Error::other("no supervisor identity")))?;
    let saved = Saved {
        boot: boot()?,
        run: run.clone(),
        record: record.clone(),
    };
    let bytes = serde_json::to_vec(&saved).map_err(|e| io(&path, "written", &e.into()))?;
    let temp = path.with_extension("new");
    let mut file = File::options()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(&temp)
        .map_err(|e| io(&temp, "created", &e))?;
    file.write_all(&bytes)
        .map_err(|e| io(&temp, "written", &e))?;
    std::fs::rename(&temp, &path).map_err(|e| io(&path, "published", &e))
}

pub(super) fn forget(folder: &Path, record: &LaunchRecord) -> Result<()> {
    if let Some(path) = record_path(folder, record) {
        super::entries::remove(&path)?;
    }
    Ok(())
}

pub(super) fn observe_existing(folder: &Path, root: &Path) -> Result<()> {
    match folder.symlink_metadata() {
        Ok(_) => {
            let _held = lock(folder, Instant::now() + Duration::from_secs(10))?;
            observe(folder, root, false)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(folder, "read", &e)),
    }
}

pub(super) fn observe(folder: &Path, root: &Path, prune: bool) -> Result<()> {
    reconcile(folder, root, &[], prune)
}

/// A logout can remove entries before their directory. Never treat that partial runtime as an
/// empty ledger either. Intact live leases already debit the plan, so no extra debit is needed.
pub(super) fn reconcile(
    folder: &Path,
    root: &Path,
    leases: &[crate::schedule::Live],
    prune: bool,
) -> Result<()> {
    let current = boot()?;
    for path in super::entries::list(folder)? {
        let Some(bytes) = read_small(&path)? else {
            continue;
        };
        let saved: Saved =
            serde_json::from_slice(&bytes).map_err(|e| io(&path, "read", &e.into()))?;
        if saved.boot == current {
            if leases.iter().any(|l| {
                l.lease.run() == &saved.run && Some(l.lease.ticket.seq) == saved.record.registered
            }) {
                continue;
            }
            match saved.record.presence() {
                Presence::Absent => {}
                Presence::Present => {
                    return Err(no_runtime(
                        root,
                        &format!("prior run {} still has processes", saved.run),
                    ));
                }
                Presence::Unknown(why) => return Err(no_runtime(root, &why)),
            }
        }
        if prune {
            super::entries::remove(&path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    fn the_lost_ledger_does_not_hide_a_surviving_group() {
        let test = tempfile::tempdir().expect("temp");
        let retained = test.path().join("home");
        let runtime = test.path().join("lost-runtime");
        let _lock = prepare(&retained).expect("recovery");
        let mut process = std::process::Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .expect("group");
        let pid = process.id();
        let start = crate::machine::procs::start_of(pid).expect("process start");
        let mut record = LaunchRecord::admitted();
        record.stage = super::super::Stage::Running;
        record.supervisor = Some((pid, start));
        record.group = Some((pid, start));
        publish(&retained, &RunId::new("orphan").expect("id"), &record).expect("record");
        let observed = observe(&retained, &runtime, true);
        process.kill().expect("cleanup");
        process.wait().expect("reap");
        assert!(
            observed
                .expect_err("the runtime cannot be recreated")
                .cause
                .contains("orphan")
        );
        observe(&retained, &runtime, true).expect("regrant after the group has emptied");
    }
    #[test]
    fn a_partial_runtime_cannot_hide_a_live_recovery_record() {
        let d = tempfile::tempdir().expect("temp");
        let live = d.path().join("live");
        let kept = d.path().join("kept");
        let recovery = d.path().join("recovery");
        let mut store = super::super::Store::split(&live, &kept).expect("empty layout");
        store.recovery = Some(recovery.clone());
        let lock = prepare(&recovery).expect("recovery ledger");
        let mut process = std::process::Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .expect("group");
        let pid = process.id();
        let mut record = LaunchRecord::admitted();
        record.registered = Some(1);
        record.stage = super::super::Stage::Running;
        record.supervisor = Some((pid, crate::machine::procs::start_of(pid).expect("identity")));
        record.group = record.supervisor;
        publish(
            &recovery,
            &RunId::new("missing-lease").expect("id"),
            &record,
        )
        .expect("publish");
        drop(lock);

        let _admission = store.admission().expect("admission");
        let observed = store.scan();
        process.kill().expect("stop test process");
        process.wait().expect("reap");
        let fault = observed.expect_err("live recovery record with missing runtime lease");
        assert!(fault.cause.contains("missing-lease"), "{fault:?}");
        assert!(
            store
                .scan()
                .expect("dead recovery record is safe")
                .leases
                .is_empty()
        );
    }
}
