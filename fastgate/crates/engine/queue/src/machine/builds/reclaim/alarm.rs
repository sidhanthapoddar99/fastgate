//! Keep only the earliest wakeup on the tmpfs catalogue. A new build
//! need not move a timer forward. Its wakeup rechecks the current owners.
use super::super::{Cache, Stage, Store, disk, now_ms, tree};
use fastgate_base::time::millis;
use rustix::fs::{self, XattrFlags};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

const ALARM: &str = "user.fastgate.empty";
const NEVER: u64 = u64::MAX;

pub fn is_program(name: &std::ffi::OsStr) -> bool {
    name == fastgate_exec::isolation::systemd::cache_save::IDLE_PROGRAM
}

fn read(root: &Path) -> rustix::io::Result<(u64, u64)> {
    let mut buf = [0; 16];
    if fs::lgetxattr(root, ALARM, &mut buf[..])? != buf.len() {
        return Err(rustix::io::Errno::INVAL);
    }
    let (due, set) = buf.split_first_chunk::<8>().expect("fixed deadline");
    Ok((
        u64::from_le_bytes(*due),
        u64::from_le_bytes(set.try_into().expect("fixed timestamp")),
    ))
}

/// One metadata lookup when no catalogue exists. The hint never
/// authorizes deletion, even if it is out of date.
pub fn due(home: &Path) -> bool {
    let root = if Store::uses_private_fixture() {
        let Ok(live) = Store::location() else {
            return false;
        };
        live.join(crate::store::GENERATION).join(super::super::NAME)
    } else {
        disk::account()
    };
    match read(&root) {
        Ok((due, stamp)) => due <= now_ms() || stamp != config_stamp(home),
        Err(rustix::io::Errno::NOENT) => false,
        Err(_) => true,
    }
}

// Also notice a config removed or replaced with an older copy.
fn config_stamp(home: &Path) -> u64 {
    home.join("fastgate.yaml")
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok())
        .and_then(|d| d.as_nanos().try_into().ok())
        .unwrap_or_default()
}

impl Cache {
    pub fn with_expiry(mut self, home: &Path, after: Option<Duration>) -> Self {
        self.expiry = after.map(|d| (home.to_owned(), d));
        self
    }

    pub(in crate::machine::builds) fn arm_expiry(&self) {
        if let Some((home, after)) = &self.expiry {
            let _ = arm(
                &self.store,
                home,
                now_ms().saturating_add(millis(*after)),
                false,
            );
        }
    }
}

fn arm(store: &Store, home: &Path, when: u64, fired: bool) -> io::Result<()> {
    let root = disk::path(store);
    let now = now_ms();
    let dir = tree::catalog_dir(&root)?;
    let lock = fastgate_base::fs::flock::FileLock::exclusive(dir.into())?;
    let stamp = config_stamp(home);
    if !fired
        && let Ok((old, previous)) = read(&root)
        && old > now
        && old <= when
        && previous == stamp
    {
        return Ok(());
    }
    let bytes = [when.to_le_bytes(), stamp.to_le_bytes()].concat();
    let _ = fs::fsetxattr(lock.file(), ALARM, &bytes, XattrFlags::empty());
    drop(lock);
    if store.is_account_queue() && when != NEVER {
        let delay = Duration::from_millis(when.saturating_sub(now).max(1));
        let _ = fastgate_exec::isolation::systemd::cache_save::schedule_idle(delay, home);
    }
    Ok(())
}

/// Both the user timer and the next command after a missed timer use
/// the current setting and the last completed build of each checkout.
pub fn expire(
    store: &Store,
    home: &Path,
    after: Option<Duration>,
    stage: Stage,
    fired: bool,
) -> io::Result<u64> {
    let root = disk::path(store);
    if !disk::exists(&root)? {
        return Ok(0);
    }
    let now = now_ms();
    let interval = after.map_or(NEVER, millis);
    let mut next = NEVER;
    let result = if let Some(cutoff) = now.checked_sub(interval) {
        super::clear_before(store, cutoff, stage, &mut next)
    } else {
        Ok(0)
    };
    let retry = now_ms().saturating_add(60_000);
    let wake = next.saturating_add(interval);
    let wake = if result.is_err() || wake <= now {
        retry
    } else {
        wake
    };
    arm(store, home, wake, fired)?;
    result
}
