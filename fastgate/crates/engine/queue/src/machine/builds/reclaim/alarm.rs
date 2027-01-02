//! Keep only the earliest wakeup on the tmpfs catalogue. A new build
//! need not move a timer forward. Its wakeup rechecks the current owners.
use super::super::tree;
use super::super::{Cache, Stage, Store, disk, now_ms};
use fastgate_base::time::millis;
use rustix::fs::{self, AtFlags, Mode, OFlags};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime};

const ALARM: &str = "deadline";
const STAGING: &str = "deadline.new";
const NEVER: u64 = u64::MAX;

pub fn is_program(name: &std::ffi::OsStr) -> bool {
    name == fastgate_exec::isolation::systemd::cache_save::IDLE_PROGRAM
}

// Keep the hint on tmpfs beside the catalogue. Other versions can
// then keep treating every catalogue entry as a checkout directory.
fn write(root: &Path, when: u64, stamp: u64) -> io::Result<()> {
    let (ref dir, _) = disk::private_dir(&root.with_extension("idle"))?;
    // There is only one writer under the catalogue lock. Recover a
    // temporary file left by a previous owner without following links.
    match fs::unlinkat(dir, STAGING, AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => {}
        Err(e) => return Err(e.into()),
    }
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let mut file = File::from(fs::openat(dir, STAGING, flags, Mode::RUSR | Mode::WUSR)?);
    file.write_all(&[when.to_le_bytes(), stamp.to_le_bytes()].concat())?;
    fs::renameat(dir, STAGING, dir, ALARM)?;
    Ok(())
}

fn read(root: &Path) -> io::Result<(u64, u64)> {
    let dir = tree::catalog_dir(&root.with_extension("idle"))?;
    let mut buf = [0; 16];
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    File::from(fs::openat(dir, ALARM, flags, Mode::empty())?).read_exact(&mut buf)?;
    let (due, set) = buf.split_first_chunk::<8>().expect("fixed deadline");
    Ok((
        u64::from_le_bytes(*due),
        u64::from_le_bytes(set.try_into().expect("fixed timestamp")),
    ))
}

/// A missing catalogue needs no scan. The hint never
/// authorizes deletion, even if it is out of date.
pub fn due(home: &Path, fired: bool) -> bool {
    let root = if Store::uses_private_fixture() {
        let Ok(live) = Store::location() else {
            return false;
        };
        live.join(crate::store::GENERATION).join(super::super::NAME)
    } else {
        disk::account()
    };
    due_in(&root, home, fired)
}

fn due_in(root: &Path, home: &Path, fired: bool) -> bool {
    match read(root) {
        // Manual clearing can retire the deadline while the timer
        // is queued. Skip that wakeup before reading the configuration.
        Ok((due, _)) if fired => due != NEVER,
        Ok((due, stamp)) => due <= now_ms() || stamp != config_stamp(home),
        Err(_) => root.is_dir(),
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
    pub fn with_expiry(self, home: &Path, after: Option<Duration>) -> Self {
        if let Some(after) = after {
            let when = now_ms().saturating_add(millis(after));
            let _ = arm(&self.store, home, when, false);
        }
        self
    }
}

fn arm(store: &Store, home: &Path, when: u64, fired: bool) -> io::Result<()> {
    let root = disk::path(store);
    let now = now_ms();
    let lock = disk::exclusive_catalogue(&root)?;
    let stamp = config_stamp(home);
    if !fired
        && let Ok((old, previous)) = read(&root)
        && old > now
        && old <= when
        && previous == stamp
    {
        return Ok(());
    }
    write(&root, when, stamp)?;
    drop(lock);
    if when != NEVER
        && let Some(env) = timer_env(store)
    {
        let delay = Duration::from_millis(when.saturating_sub(now).max(1));
        let _ = fastgate_exec::isolation::systemd::cache_save::schedule_idle(delay, home, env);
    }
    Ok(())
}

// An isolated test must opt into the real manager and its timer must
// inherit the same private queue, including on a second wakeup.
fn timer_env(store: &Store) -> Option<Vec<String>> {
    if store.is_account_queue() {
        return Some(Vec::new());
    }
    #[cfg(feature = "test-queue")]
    if std::env::var("FG_TEST_RAM_TIMER").as_deref() == Ok("1") {
        let queue = crate::store::private_runtime()?.into_string().ok()?;
        let runtime = std::env::var("FG_TEST_RUNTIME").ok()?;
        return Some(vec![
            format!("{}={queue}", fastgate_base::env::PRIVATE_QUEUE_ENV),
            format!("FG_TEST_RUNTIME={runtime}"),
            "FG_TEST_RAM_TIMER=1".into(),
        ]);
    }
    None
}

/// Check again under the claim lock. A concurrent claim may have
/// installed a new deadline while the saver was writing to disk.
pub(super) fn after_clear(store: &Store, home: Option<&Path>) -> io::Result<bool> {
    let root = disk::path(store);
    if !disk::exists(&root)? {
        return Ok(true);
    }
    let lock = disk::exclusive_catalogue(&root)?;
    let empty = root.read_dir()?.next().transpose()?.is_none();
    if empty {
        let old = read(&root).ok();
        let stamp = home
            .map(config_stamp)
            .or_else(|| old.map(|(_, stamp)| stamp))
            .unwrap_or_default();
        if old != Some((NEVER, stamp)) {
            write(&root, NEVER, stamp)?;
        }
    }
    drop(lock);
    if store.is_account_queue() {
        // Recheck dirty slots before stopping the shared shutdown saver.
        super::super::packages::arm();
    }
    Ok(empty)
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
        super::clear_before(store, cutoff, stage, &mut next, None).map(|freed| freed.total())
    } else {
        Ok(0)
    };
    if result.is_ok() && after.is_some() && after_clear(store, Some(home))? {
        return result;
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builds::{fixture_cache, fixture_tmpfs};

    #[test]
    fn an_interrupted_claim_replaces_a_disabled_idle_deadline() {
        let dir = fixture_tmpfs();
        let home = dir.path();
        let store = Store::at(&home.join("queue")).unwrap();
        let cache = fixture_cache(&store, home);
        let root = disk::path(&store);
        arm(&store, home, NEVER, false).unwrap();
        let start = now_ms();
        drop(cache.with_expiry(home, Some(Duration::from_secs(60))));
        let (when, _) = read(&root).unwrap();
        assert!(
            (start + 60_000..=now_ms() + 60_000).contains(&when),
            "{when}"
        );
    }

    #[test]
    fn the_idle_hint_survives_without_user_attributes() {
        let dir = fixture_tmpfs();
        let home = dir.path();
        let store = Store::at(&home.join("queue")).unwrap();
        let cache = fixture_cache(&store, home);
        let root = disk::path(&store);
        let first = now_ms() + 60_000;
        arm(&store, home, first, false).unwrap();
        let _ = rustix::fs::lremovexattr(&root, "user.fastgate.empty");
        arm(&store, home, first + 60_000, false).unwrap();
        assert_eq!(read(&root).unwrap().0, first);
        assert_eq!(crate::builds::retained_bytes(&store).unwrap(), 0);
        // Older readers expect only checkout directories in this generation.
        assert_eq!(root.read_dir().unwrap().count(), 1);
        drop(cache);
    }

    #[test]
    fn an_empty_cache_remembers_the_zero_budget_instead_of_rescanning() {
        let dir = fixture_tmpfs();
        let home = dir.path();
        let store = Store::at(&home.join("queue")).unwrap();
        let cache = fixture_cache(&store, home);
        let root = disk::path(&store);
        let stage: Stage = |_, _, _| panic!("fixture has no packages");
        crate::builds::tests::end_with(&store, cache, 8192);
        crate::builds::clear_idle(&store, u64::MAX, stage).unwrap();
        std::fs::write(home.join("fastgate.yaml"), "ram: { budget: 0GiB }").unwrap();
        assert!(due_in(&root, home, false));
        crate::builds::clear_home(&store, home, stage).unwrap();
        assert!(!due_in(&root, home, false));
    }

    #[test]
    fn clearing_the_last_checkout_retires_its_deadline() {
        for timer in [false, true] {
            let dir = fixture_tmpfs();
            let home = dir.path();
            let store = Store::at(&home.join("queue")).unwrap();
            let cache = fixture_cache(&store, home);
            let root = disk::path(&store);
            let deadline = || read(&root).unwrap().0;
            let when = now_ms() + 60_000;
            arm(&store, home, when, false).unwrap();
            let clear = || {
                let stage: Stage = |_, _, _| panic!("fixture has no packages");
                if timer {
                    expire(&store, home, Some(Duration::ZERO), stage, true).unwrap();
                } else {
                    crate::builds::clear_idle(&store, u64::MAX, stage).unwrap();
                }
            };
            if !timer {
                clear();
                assert_eq!(deadline(), when);
            }
            let bucket = crate::builds::tests::end_with(&store, cache, 8192);
            clear();
            assert!(!bucket.exists());
            assert_eq!(deadline(), NEVER);
            assert!(!due_in(&root, home, true));
        }
    }
}
