//! What a run does about the targets whose end no worker of it could settle.

use super::Work;
use crate::commands::open_ends::OpenEnds;
use crate::commands::run::{Folder, Home, Stands};
use fastgate_queue::Lease;
use fastgate_store::Area;
use std::collections::BTreeSet;

impl Work<'_> {
    /// The notes of this run, which holds `lease`.
    pub(in crate::commands::run) fn open_ends<'a>(
        &'a self,
        home: &'a Home,
        lease: &'a Lease,
    ) -> OpenEnds<'a> {
        OpenEnds {
            home,
            project: self.project,
            lease: lease.run().as_str(),
            run: self.run_id,
        }
    }

    /// Ends the passes of the leaves whose end no worker of the run settled, the run not having
    /// ended green. One that the user `stopped` says nothing against a leaf with no failed case.
    pub(super) fn settle_open_ends(
        &self,
        home: &Home,
        (lease, stands): (&Lease, Stands),
        stopped: bool,
    ) {
        let left = self.open_ends(home, lease).left(stopped);
        if left.leaves.is_empty() {
            return left.settled();
        }
        let folder = home.project_dir(Area::Logs, self.project).ok();
        let folder = folder.map(|(runs, _)| runs.join(self.run_id));
        if let Some(dir) = folder.and_then(|folder| Folder::open_private(&folder).ok())
            && self.end_passes(home, &dir, &left.leaves, (lease, stands))
        {
            left.settled();
        }
    }

    /// Ends the passes of `leaves` over the files as they are now, and all of one whose files were
    /// written since the run began, for the run at `dir`. `false` when the store cannot be opened.
    pub(super) fn end_passes(
        &self,
        home: &Home,
        dir: &Folder,
        leaves: &BTreeSet<String>,
        (lease, stands): (&Lease, Stands),
    ) -> bool {
        let Some(args) = self.args.filter(|_| !leaves.is_empty() && !self.audit) else {
            return true;
        };
        self.deciding(
            home,
            dir,
            args,
            Some(lease),
            |verdicts, config, languages| {
                let Some(verdicts) = verdicts else {
                    return false;
                };
                let leaves: Vec<&str> = leaves.iter().map(String::as_str).collect();
                let place = (self.loaded.root.as_path(), config, languages);
                let lease = (&lease.env()[..], stands);
                super::again::failed(&leaves, lease, place, (verdicts, self.started));
                true
            },
        )
    }
}
