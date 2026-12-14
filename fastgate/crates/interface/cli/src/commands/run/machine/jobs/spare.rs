//! The threads of the run that no target holds, lent to its Rust targets as test slots: those
//! nobody took, and those a finished target gave back. The run keeps them while a target waits to
//! start, and lends them once none does, so it never needs one back.

use super::share::TargetShare;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_lang_rust::runner::SpareSlots;

pub(super) struct Spare {
    run: Folder,
    lent: Vec<SpareSlots>,
    threads: u32,
}

impl Spare {
    /// The spare threads of the run in folder `run`, none lent yet.
    pub(super) fn new(run: Folder) -> Self {
        Self {
            run,
            lent: Vec::new(),
            threads: 0,
        }
    }

    /// The threads of killed workers on which a case of another target still runs. They went back
    /// to the run with the worker, but nothing may start on them until those cases end.
    pub(super) fn orphaned(&self) -> u32 {
        SpareSlots::orphaned(&self.run)
    }

    /// Lends every thread that no target holds and that is not lent yet, so the run has at most
    /// `cases` slots in all. `shares` says what its targets hold.
    pub(super) fn lend<'a>(&mut self, cases: u32, shares: impl Iterator<Item = &'a TargetShare>) {
        let held: u32 = shares.filter_map(TargetShare::held).sum();
        let free = cases.saturating_sub(held.saturating_add(self.threads));
        if free == 0 {
            return;
        }
        let free = free.saturating_sub(self.orphaned());
        if free > 0 {
            self.lent.extend(SpareSlots::lend(&self.run, free));
            self.threads += free;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::{Folder, Spare, TargetShare};
    use fastgate_base::fs::flock::{FileLock, open_lock_file};

    /// Writes the files of a killed worker into the pool of the run in `run`: nobody holds its
    /// member lock, and a case of another target holds its one slot until the lock this gives is
    /// dropped.
    pub(in super::super) fn killed(run: &Folder) -> FileLock {
        let pool = std::fs::read_dir(run.path()).expect("run").flatten();
        let pool = pool.map(|entry| entry.path()).next().expect("the pool");
        let file = |name: &str| open_lock_file(&pool.join(name)).expect("a lock file");
        drop(file("killed.member"));
        FileLock::try_exclusive(file("killed.slot-0")).expect("the case's slot")
    }

    /// The slots a run lends and the widths its targets hold never add up to more than the cases it
    /// may run at once. A target that memory keeps below its width counts for all it may run.
    #[test]
    fn a_run_lends_only_what_no_target_holds_and_lends_it_once() {
        let dir = tempfile::tempdir().expect("run");
        let run = Folder::claim(&dir.path().join("run")).expect("run folder");
        let lent = |cases: u32, steps: &[&[TargetShare]]| {
            let mut spare = Spare::new(run.clone());
            let lent = |shares: &&[TargetShare]| {
                spare.lend(cases, shares.iter());
                spare.threads
            };
            steps.iter().map(lent).collect::<Vec<u32>>()
        };
        let runs = |width| TargetShare::Started { width };
        let kept = TargetShare::Pooled { width: 5 };
        let stranded = TargetShare::Stranded {
            width: 5,
            why: "unproved".into(),
        };
        assert_eq!(lent(8, &[&[runs(5), runs(1)], &[runs(5), runs(1)]]), [2, 2]);
        assert_eq!(
            lent(8, &[&[kept, runs(1)], &[TargetShare::Returned, runs(1)]]),
            [2, 7],
            "a share goes to the run only once it is returned"
        );
        assert_eq!(lent(8, &[&[stranded, runs(1)]]), [2]);
        assert_eq!(lent(4, &[&[runs(22)], &[runs(1)]]), [0, 3]);
    }

    /// A killed worker's threads come back to the run, but the one a case of another target still
    /// runs on is lent only once that case ends.
    #[test]
    fn a_killed_workers_busy_thread_is_lent_only_once_the_case_on_it_ends() {
        let dir = tempfile::tempdir().expect("run");
        let run = Folder::claim(&dir.path().join("run")).expect("run folder");
        let mut spare = Spare::new(run.clone());
        let shares = [TargetShare::Started { width: 1 }, TargetShare::Returned];
        spare.lend(2, shares.iter());
        let case = killed(&run);
        assert_eq!(spare.orphaned(), 1);
        spare.lend(4, shares.iter());
        assert_eq!(spare.threads, 2, "one more, and one still busy");
        drop(case);
        spare.lend(4, shares.iter());
        assert_eq!(spare.threads, 3);
    }
}
