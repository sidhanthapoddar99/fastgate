//! The settings file belongs to this process's home. Never follow a path from
//! another run's receipt. Only the planning copy changes, never a live limit.
use super::{Scan, Store};
use fastgate_base::fs::inspect::Identity;
use fastgate_diag::Result;
use fastgate_schedule::model::{Kept, Limits, Machine, Ticket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

type Read = fn(&Path) -> Result<Limits>;
type Stamp = Option<Identity>;

#[derive(Debug)]
pub(super) struct ReserveFile {
    path: PathBuf,
    read: Read,
    last: Mutex<Option<(Stamp, Limits)>>,
}

fn stamp(path: &Path) -> Result<Stamp> {
    match std::fs::metadata(path) {
        Ok(m) => Identity::from_path(path, &m)
            .map(Some)
            .map_err(|e| super::io(path, "read", &e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(super::io(path, "read", &e)),
    }
}

impl Store {
    /// The caller owns the config parser. Check its file only when the queue
    /// already has a reason to look at capacity.
    pub fn follow_reserve(&mut self, read: Read) {
        if let Some(home) = self.home() {
            self.reserve_file = Some(Arc::new(ReserveFile {
                path: Path::new(home).join(fastgate_base::config_files::MAIN),
                read,
                last: Mutex::new(None),
            }));
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture_reserve(&mut self, home: &Path, read: Read) {
        self.home = Some(home.to_string_lossy().into_owned());
        self.follow_reserve(read);
    }

    pub(crate) fn reserve_path(&self) -> Option<&Path> {
        self.reserve_file.as_ref().map(|f| f.path.as_path())
    }

    pub(crate) fn current_limits(&self) -> Result<Option<Limits>> {
        let Some(file) = &self.reserve_file else {
            return Ok(None);
        };
        let mut last = fastgate_base::sync::lock(&file.last);
        let now = stamp(&file.path)?;
        if let Some((old, limits)) = last.as_ref()
            && *old == now
        {
            return Ok(Some(*limits));
        }
        let next = (file.read)(file.path.parent().expect("file in home"))?;
        *last = Some((now, next));
        Ok(Some(next))
    }

    pub(crate) fn apply_reserve(
        &self,
        scan: &mut Scan,
        machine: &Machine,
        current: Limits,
    ) -> Result<()> {
        let Some(home) = self.home() else {
            return Ok(());
        };
        let current = crate::probe::Named::read().limits(current);
        let kept = current.budget(machine)?.kept();
        scan.current = Some(kept);
        let here = |t: &Ticket| t.who.home.as_deref() == Some(home);
        for live in &mut scan.leases {
            let l = &mut live.lease;
            if here(&l.ticket)
                && let Some(recorded) = l.kept
            {
                // The run's own starts and stops go by the recorded floor until it ends.
                let kept = Kept {
                    floor: recorded.floor,
                    ..kept
                };
                refresh(&mut l.ticket, kept);
                l.kept = Some(l.ticket.policy.shared.unwrap_or(kept));
            }
        }
        for t in scan.tickets.iter_mut().filter(|t| here(t)) {
            refresh(t, kept);
        }
        Ok(())
    }
}

/// A private override may choose a different share for this command only.
/// Its protection for neighbours can be no larger than the home's reserve.
pub(crate) fn refresh(t: &mut Ticket, kept: Kept) {
    if t.parent.is_some() {
        return;
    }
    if let Some(shared) = &mut t.policy.shared {
        let own = t.policy.kept;
        *shared = Kept {
            threads: own.threads.min(kept.threads),
            memory: own.memory.min(kept.memory),
            floor: own.floor.min(kept.floor),
        };
    } else {
        t.policy.kept = kept;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Scan;
    use fastgate_base::amount::Amount;
    use fastgate_schedule::model::Lease;
    use fastgate_schedule::schedule::expected;

    #[test]
    fn current_settings_replace_old_protection_only_for_this_home() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::at(dir.path()).unwrap();
        store.home = Some("here".into());
        let machine = Machine::fixed(16, 16 << 30, 16 << 30);
        let mut scan = Scan::default();
        let old = Kept {
            threads: 4,
            memory: 8 << 30,
            floor: 3 << 30,
        };
        for home in ["here", "elsewhere"] {
            let mut t = Ticket::fixture(home, 1, 1 << 30);
            t.who.home = Some(home.into());
            t.policy.kept = old;
            let mut l = expected(&machine, &[], &t);
            l.lease = Lease::fixture(t, 1);
            l.lease.kept = Some(old);
            scan.leases.push(l);
        }
        let mut private = scan.leases[0].lease.ticket.clone();
        private.policy.shared = Some(old);
        scan.tickets.push(private);
        let mut limits = Limits::fixture(1 << 30);
        limits.reserve_cpu = Amount::Count(1);
        store.apply_reserve(&mut scan, &machine, limits).unwrap();
        let current = limits.budget(&machine).unwrap().kept();
        assert!(current.floor < old.floor);
        let live = Kept {
            floor: old.floor,
            ..current
        };
        assert_eq!(scan.leases[0].lease.kept, Some(live));
        assert_eq!(scan.leases[1].lease.kept, Some(old));
        assert_eq!(scan.tickets[0].policy.kept, old);
        assert_eq!(scan.tickets[0].policy.shared, Some(current));
    }
}
