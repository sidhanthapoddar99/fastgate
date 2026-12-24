//! What a run does about the targets whose end no worker of it could settle.

use super::Work;
use crate::commands::open_ends::OpenEnds;
use crate::commands::run::{Folder, Home, Stands};
use fastgate_diag::Diagnostic;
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
    /// ended green, and gives what there is to tell a person of that. One that the user `stopped` says
    /// nothing against a leaf with no failed case.
    pub(super) fn settle_open_ends(
        &self,
        home: &Home,
        (lease, stands): (&Lease, Stands),
        stopped: bool,
    ) -> Vec<Diagnostic> {
        let left = self.open_ends(home, lease).left(stopped);
        if left.leaves.is_empty() {
            left.settled();
            return Vec::new();
        }
        let folder = home.project_dir(Area::Logs, self.project).ok();
        let folder = folder.map(|(runs, _)| runs.join(self.run_id));
        let dir = folder.and_then(|folder| Folder::open_private(&folder).ok());
        let ended = dir.and_then(|dir| {
            let lease = (lease, stands);
            self.end_passes(home, &dir, &left.leaves, lease)
        });
        if ended.is_some() {
            left.settled();
        }
        ended.unwrap_or_default()
    }

    /// Ends the passes of `leaves` over the files as they are now, and all of one whose files were
    /// written since the run began, for the run at `dir`, and gives what there is to tell a person of
    /// that. `None` when the store cannot be opened.
    pub(super) fn end_passes(
        &self,
        home: &Home,
        dir: &Folder,
        leaves: &BTreeSet<String>,
        (lease, stands): (&Lease, Stands),
    ) -> Option<Vec<Diagnostic>> {
        let Some(args) = self.args.filter(|_| !leaves.is_empty() && !self.audit) else {
            return Some(Vec::new());
        };
        self.deciding(
            home,
            dir,
            args,
            Some(lease),
            |verdicts, config, languages| {
                let mut verdicts = verdicts?;
                let leaves: Vec<&str> = leaves.iter().map(String::as_str).collect();
                let place = (self.loaded.root.as_path(), config, languages);
                let lease = (&lease.env()[..], stands);
                super::again::failed(&leaves, lease, place, (&mut verdicts, self.started));
                Some(verdicts.said())
            },
        )
    }
}
