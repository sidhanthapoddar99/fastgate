//! A group unit's ledger: the members its live launcher saw, written while it can still prove
//! their ancestry, so a process that outlives the launcher can find them after their parents die
//! and they leave the launcher's tree. Built on the shared identity ledger in `darwin::ledger`;
//! keeps the group's 250 ms pacing, change check and `members.json` file name.

use crate::isolation::darwin::ledger as shared;
use fastgate_base::process::{Birth, BootToken, Identity};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The file in a ledger folder that holds the members.
pub fn file_in(dir: &Path) -> PathBuf {
    dir.join("members.json")
}

/// The writer a launcher keeps: it records its live descendants at most every 250 ms, and only
/// when they changed.
pub struct Ledger {
    dir: PathBuf,
    launcher: (u32, u64),
    observed: BTreeMap<u32, u64>,
    next: Instant,
}

impl Ledger {
    /// A ledger kept in `dir`, which the caller made before anything could run in the tree, by
    /// the launcher with process ID and start `launcher`.
    pub fn new(dir: &Path, launcher: (u32, u64)) -> Self {
        Self {
            dir: dir.to_path_buf(),
            launcher,
            observed: BTreeMap::new(),
            next: Instant::now(),
        }
    }

    /// Writes the ledger at once with this process's live descendants, whose direct child is
    /// `child`, even when none is seen: called before the payload starts, so a ledger is there
    /// whenever the payload could have run.
    pub fn begin(&mut self, child: u32) -> Result<(), String> {
        self.next = Instant::now() + Duration::from_millis(250);
        let now = super::members::members(child)?;
        self.write(now)
    }

    /// Records every live descendant of this process, whose direct child is `child`.
    pub fn refresh(&mut self, child: u32) -> Result<(), String> {
        if Instant::now() < self.next {
            return Ok(());
        }
        self.next = Instant::now() + Duration::from_millis(250);
        let now = super::members::members(child)?;
        if now == self.observed {
            return Ok(());
        }
        self.write(now)
    }

    fn write(&mut self, now: BTreeMap<u32, u64>) -> Result<(), String> {
        let boot = boot_id()?;
        let members: Vec<Identity> = now
            .iter()
            .map(|(&pid, &ticks)| identity((pid, ticks), boot))
            .collect();
        shared::Ledger::new(&file_in(&self.dir), identity(self.launcher, boot)).write(&members)?;
        self.observed = now;
        Ok(())
    }
}

/// The members the ledger at `file` names, by process ID and start ticks: none when it was never
/// written or is from another boot, and an error when it is there but cannot be read.
pub fn read(file: &Path) -> Result<BTreeMap<u32, u64>, String> {
    match shared::read(file)? {
        Some(members) => to_map(members),
        None => Ok(BTreeMap::new()),
    }
}

/// The members the ledger at `file` names when `launcher`, by process ID and start, wrote it in
/// this boot. `None` when there is no such ledger: never written, from another boot, or written by
/// another launcher. An error when it is there but cannot be read.
pub fn read_for(file: &Path, launcher: (u32, u64)) -> Result<Option<BTreeMap<u32, u64>>, String> {
    let boot = boot_id()?;
    match shared::read_for(file, &identity(launcher, boot))? {
        Some(members) => to_map(members).map(Some),
        None => Ok(None),
    }
}

fn boot_id() -> Result<&'static str, String> {
    fastgate_base::process::boot_id().map_err(|e| format!("{}: {e}", fastgate_base::proc::BOOT_ID))
}

fn identity((pid, ticks): (u32, u64), boot: &str) -> Identity {
    Identity {
        pid,
        birth: Birth::LinuxTicks {
            ticks,
            boot: BootToken::new(boot),
        },
    }
}

fn to_map(members: Vec<Identity>) -> Result<BTreeMap<u32, u64>, String> {
    members
        .into_iter()
        .map(|who| match who.birth {
            Birth::LinuxTicks { ticks, .. } => Ok((who.pid, ticks)),
            _ => Err(format!("process {} has no Linux start ticks", who.pid)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger_json(boot: &str, launcher: (u32, u64), members: &[(u32, u64)]) -> String {
        let members: Vec<_> = members
            .iter()
            .map(|&(pid, ticks)| serde_json::json!({"pid": pid, "ticks": ticks}))
            .collect();
        serde_json::json!({
            "boot_id": boot,
            "launcher": {"pid": launcher.0, "ticks": launcher.1},
            "members": members,
        })
        .to_string()
    }

    #[test]
    fn only_a_ledger_from_this_boot_names_members() {
        let root = tempfile::tempdir().expect("fixture");
        let file = file_in(root.path());
        assert_eq!(read(&file), Ok(BTreeMap::new()), "never written");
        let boot = boot_id().expect("boot ID");
        std::fs::write(&file, ledger_json("an-earlier-boot", (5, 9), &[(7, 42)])).unwrap();
        assert_eq!(read(&file), Ok(BTreeMap::new()));
        std::fs::write(&file, ledger_json(boot, (5, 9), &[(7, 42)])).unwrap();
        assert_eq!(read(&file), Ok(BTreeMap::from([(7, 42)])));
        // An older build's map-shaped ledger is refused so its room stays held.
        let legacy = serde_json::json!({"boot_id": boot, "members": {"7": 42}});
        std::fs::write(&file, legacy.to_string()).unwrap();
        assert!(read(&file).is_err(), "legacy format is refused");
        std::fs::write(&file, "{").expect("a torn ledger");
        assert!(read(&file).is_err(), "an unreadable ledger proves nothing");
    }

    #[test]
    fn only_a_ledger_its_launcher_wrote_ties_a_group_to_it() {
        let root = tempfile::tempdir().expect("fixture");
        let file = file_in(root.path());
        assert_eq!(read_for(&file, (5, 9)), Ok(None), "never written");
        let boot = boot_id().expect("boot ID");
        std::fs::write(&file, ledger_json(boot, (5, 8), &[(7, 42)])).unwrap();
        assert_eq!(
            read_for(&file, (5, 9)),
            Ok(None),
            "the same ID under another start"
        );
        std::fs::write(&file, ledger_json("an-earlier-boot", (5, 9), &[(7, 42)])).unwrap();
        assert_eq!(read_for(&file, (5, 9)), Ok(None));
        std::fs::write(&file, ledger_json(boot, (5, 9), &[(7, 42)])).unwrap();
        assert_eq!(read_for(&file, (5, 9)), Ok(Some(BTreeMap::from([(7, 42)]))));
        std::fs::write(&file, "{").expect("a torn ledger");
        assert!(read_for(&file, (5, 9)).is_err());
    }

    #[test]
    fn a_begun_ledger_names_its_launcher_and_child_before_any_refresh() {
        let root = tempfile::tempdir().expect("fixture");
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("a child");
        let me = std::process::id();
        let born = fastgate_base::process::linux::start_ticks(me).expect("its start");
        let mut ledger = Ledger::new(root.path(), (me, born));
        ledger.begin(child.id()).expect("begun");
        let named = read_for(&file_in(root.path()), (me, born)).expect("read");
        let _ = child.kill();
        let _ = child.wait();
        let named = named.expect("its launcher wrote it");
        assert!(named.contains_key(&child.id()), "{named:?}");
    }
}
