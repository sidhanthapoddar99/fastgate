//! Why a disk stops a new run: each disk once, what takes the most there, and a command that frees
//! space. A run does not wait for a disk, because its wait would free nothing.

use super::{DiskPolicy, blocked};
use crate::Queue;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_schedule::reason::reason_text;
use fastgate_schedule::schedule::Reason;
use fastgate_store::Home;
use std::path::PathBuf;

/// What takes the space of disks that are too full.
#[derive(Debug, Default)]
pub struct Taken {
    /// The largest first, such as `13.3 GiB in /home/me/app/target`.
    pub most: Vec<String>,
    /// The command that frees the most of it.
    pub frees: Option<String>,
}

/// Finds what takes the space on the disks of these paths. It may walk folders, because only a run
/// that stops here asks.
pub type Finds = fn(&Home, &[PathBuf]) -> Taken;

impl Queue {
    /// Whether the disks of `policy` have room for a new run now.
    pub fn check_disks(&self, policy: &DiskPolicy) -> fastgate_diag::Result<()> {
        blocked(policy).map_or(Ok(()), |reason| Err(self.stopped_by(&reason)))
    }

    /// The end of a new run that `reason` stops.
    pub(crate) fn stopped_by(&self, reason: &Reason) -> Box<Diagnostic> {
        let mut fault = refusal(reason);
        if fault.code.id == code::DISK_TOO_LOW.id
            && let Some((home, finds)) = &self.taken
        {
            let taken = finds(home, &low_paths(reason));
            if !taken.most.is_empty() {
                let most = taken.most.join(", ");
                fault = fault.note(format!("the largest there that fastgate knows: {most}"));
            }
            fault.next = taken.frees;
        }
        fault.boxed()
    }
}

pub(crate) fn refusal(reason: &Reason) -> Diagnostic {
    unusable(reason).unwrap_or_else(|| Diagnostic::error(&code::DISK_TOO_LOW, reason_text(reason)))
}

/// The fault of a disk that could never let the run start, or that nothing is known of.
pub(crate) fn unusable(reason: &Reason) -> Option<Diagnostic> {
    fn permanent(reason: &Reason) -> Option<&'static fastgate_diag::Code> {
        match reason {
            Reason::DiskImpossible { .. } => Some(&code::NEVER_FITS),
            Reason::DiskUnknown { .. } => Some(&code::MACHINE_UNREADABLE),
            Reason::DiskPaths { reasons } => reasons
                .iter()
                .filter_map(permanent)
                .max_by_key(|diagnostic| diagnostic.id == code::NEVER_FITS.id),
            _ => None,
        }
    }
    permanent(reason).map(|code| Diagnostic::error(code, reason_text(reason)))
}

/// A path on each disk of `reason` that is below its floor.
fn low_paths(reason: &Reason) -> Vec<PathBuf> {
    match reason {
        Reason::DiskFloor { path, .. } => vec![path.clone()],
        Reason::DiskPaths { reasons } => reasons.iter().flat_map(low_paths).collect(),
        _ => Vec::new(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::disk::{ProbeSet, Space, policy};
    use fastgate_base::amount::DiskFloor;

    /// A disk of 2 TiB with this much left, seen at `path`.
    fn space(path: &str, filesystem_device: u64, available: u64) -> (PathBuf, Space) {
        let space = Space {
            path: path.into(),
            filesystem_device,
            total: 2 << 40,
            user_capacity_ceiling: 2 << 40,
            available,
            floor: 0,
        };
        (path.into(), space)
    }

    /// What stops a run that writes to these, when two folders lie on a disk with 30 GiB left.
    fn reason() -> Reason {
        let disks = [
            space("/home/app", 1, 30 << 30),
            space("/home/me/.fastgate", 1, 30 << 30),
            space("/roomy", 2, 41 << 30),
            space("/var/queue", 3, 20 << 30),
        ];
        let paths = disks.iter().map(|(path, _)| path.clone());
        let policy = policy(DiskFloor::NORMAL, paths).expect("absolute paths");
        let seen = disks.map(|(path, space)| (path, Ok(Some(space))));
        let reason = ProbeSet::fixture(seen).blocked(&policy.expect("a floor"));
        reason.expect("two disks are low")
    }

    #[test]
    fn the_refusal_names_each_low_disk_once_and_not_a_wait() {
        let fault = refusal(&reason());
        assert_eq!(fault.code.id, "FG8041");
        let said = "/home/app has 30.0 GiB free, below the disk floor of 40.0 GiB. \
                    /var/queue has 20.0 GiB free, below the disk floor of 40.0 GiB";
        assert_eq!(fault.cause, said);
        assert!(!fault.code.explain.contains("--no-wait"));
    }

    #[test]
    fn the_refusal_says_what_takes_the_most_there_and_what_frees_it() {
        let dir = tempfile::tempdir().expect("temp");
        let store = crate::Store::at(&dir.path().join("queue")).expect("store");
        let mut queue = Queue::new(store, fastgate_schedule::Limits::test_defaults());
        let plain = queue.stopped_by(&reason());
        assert_eq!(plain.next_command(), Some("fastgate doctor"));
        assert!(plain.notes.is_empty(), "{plain:?}");
        let home = Home::fixture(dir.path().join("home"));
        queue.taken = Some((home, |_, low| Taken {
            most: low
                .iter()
                .map(|path| format!("1 GiB in {}", path.display()))
                .collect(),
            frees: Some("free it".into()),
        }));
        let fault = queue.stopped_by(&reason());
        let note = "the largest there that fastgate knows: 1 GiB in /home/app, 1 GiB in /var/queue";
        assert_eq!(fault.notes, [note]);
        assert_eq!(fault.next_command(), Some("free it"));
    }
}
