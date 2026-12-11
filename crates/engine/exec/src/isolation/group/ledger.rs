//! A group unit's ledger: the members its live launcher saw, written while it can still prove
//! their ancestry, so a process that outlives the launcher can find them after their parents die
//! and they leave the launcher's tree. A ledger from another boot names nobody. Each ledger names
//! the launcher that wrote it, by process ID and start, so a sweep can tell it is the ledger of
//! the group that launcher led.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The file in a ledger folder that holds the members.
pub fn file_in(dir: &Path) -> PathBuf {
    dir.join("members.json")
}

#[derive(Serialize, Deserialize)]
struct Written<T> {
    boot_id: T,
    members: BTreeMap<u32, u64>,
    /// The launcher that wrote it: its process ID and start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launcher: Option<(u32, u64)>,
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
        let file = file_in(&self.dir);
        let tmp = self.dir.join(".members.new");
        let written = Written {
            boot_id: fastgate_base::process::linux::boot_id()
                .map_err(|e| format!("{}: {e}", fastgate_base::proc::BOOT_ID))?,
            members: now,
            launcher: Some(self.launcher),
        };
        let data = serde_json::to_vec(&written).map_err(|e| e.to_string())?;
        if data.len() > fastgate_base::bounded_io::MAX_BYTES {
            return Err("the fallback group identity exceeds 1 MiB".into());
        }
        std::fs::write(&tmp, data)
            .and_then(|()| std::fs::rename(&tmp, &file))
            .map_err(|e| format!("{} could not be written: {e}", file.display()))?;
        self.observed = written.members;
        Ok(())
    }
}

/// The members the ledger at `file` names, by process ID and start ticks: none when it was never
/// written or is from another boot, and an error when it is there but cannot be read.
pub fn read(file: &Path) -> Result<BTreeMap<u32, u64>, String> {
    Ok(read_written(file)?.map_or_else(BTreeMap::new, |written| written.members))
}

/// The members the ledger at `file` names when `launcher`, by process ID and start, wrote it in
/// this boot. `None` when there is no such ledger: never written, from another boot, or written by
/// another launcher or by one that named itself not at all. An error when it is there but cannot
/// be read.
pub fn read_for(file: &Path, launcher: (u32, u64)) -> Result<Option<BTreeMap<u32, u64>>, String> {
    Ok(read_written(file)?
        .filter(|written| written.launcher == Some(launcher))
        .map(|written| written.members))
}

/// The ledger at `file` when it was written in this boot.
fn read_written(file: &Path) -> Result<Option<Written<String>>, String> {
    let text = match fastgate_base::bounded_io::text(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{} could not be read: {e}", file.display())),
    };
    let written: Written<String> = serde_json::from_str(&text)
        .map_err(|e| format!("{} cannot be read: {e}", file.display()))?;
    let boot = fastgate_base::process::linux::boot_id()
        .map_err(|e| format!("{}: {e}", fastgate_base::proc::BOOT_ID))?;
    Ok((written.boot_id == boot).then_some(written))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_ledger_from_this_boot_names_members() {
        let root = tempfile::tempdir().expect("fixture");
        let file = file_in(root.path());
        assert_eq!(read(&file), Ok(BTreeMap::new()), "never written");
        let boot = fastgate_base::process::linux::boot_id().expect("boot ID");
        let earlier = serde_json::json!({"boot_id": "an-earlier-boot", "members": {"7": 42}});
        std::fs::write(&file, earlier.to_string()).expect("earlier ledger");
        assert_eq!(read(&file), Ok(BTreeMap::new()));
        let now = serde_json::json!({"boot_id": boot, "members": {"7": 42}});
        std::fs::write(&file, now.to_string()).expect("this boot's ledger");
        assert_eq!(read(&file), Ok(BTreeMap::from([(7, 42)])));
        std::fs::write(&file, "{").expect("a torn ledger");
        assert!(read(&file).is_err(), "an unreadable ledger proves nothing");
    }

    #[test]
    fn only_a_ledger_its_launcher_wrote_ties_a_group_to_it() {
        let root = tempfile::tempdir().expect("fixture");
        let file = file_in(root.path());
        assert_eq!(read_for(&file, (5, 9)), Ok(None), "never written");
        let boot = fastgate_base::process::linux::boot_id().expect("boot ID");
        let unnamed = serde_json::json!({"boot_id": boot, "members": {"7": 42}});
        std::fs::write(&file, unnamed.to_string()).expect("a ledger naming no launcher");
        assert_eq!(read_for(&file, (5, 9)), Ok(None));
        let other = serde_json::json!({"boot_id": boot, "members": {"7": 42}, "launcher": [5, 8]});
        std::fs::write(&file, other.to_string()).expect("another launcher's ledger");
        assert_eq!(
            read_for(&file, (5, 9)),
            Ok(None),
            "the same ID under another start"
        );
        let earlier = serde_json::json!({"boot_id": "an-earlier-boot", "members": {"7": 42}, "launcher": [5, 9]});
        std::fs::write(&file, earlier.to_string()).expect("an earlier boot's ledger");
        assert_eq!(read_for(&file, (5, 9)), Ok(None));
        let own = serde_json::json!({"boot_id": boot, "members": {"7": 42}, "launcher": [5, 9]});
        std::fs::write(&file, own.to_string()).expect("its own ledger");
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
