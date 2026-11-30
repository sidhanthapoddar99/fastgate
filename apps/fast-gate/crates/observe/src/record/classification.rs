//! Post-run file probes run off the launcher's retirement path.

use crate::{Evidence, InputKind, Policy, Presence, dep_info, trace};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone)]
pub(super) struct Classifier {
    pub policy: Policy,
    pub cargo_workspace: Option<PathBuf>,
    cargo_reported: BTreeSet<PathBuf>,
}

impl Classifier {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            cargo_workspace: None,
            cargo_reported: BTreeSet::new(),
        }
    }

    pub fn run(
        mut self,
        mut evidence: Evidence,
        accesses: BTreeSet<trace::Access>,
        until: Instant,
    ) -> io::Result<(Self, Evidence)> {
        for access in accesses {
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if access.kind == InputKind::Executable {
                self.cargo_inputs(&mut evidence, &access.path);
            }
            self.policy.record(&mut evidence, access);
        }
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok((self, evidence))
    }

    fn cargo_inputs(&mut self, evidence: &mut Evidence, executable: &Path) {
        let Some(workspace) = self.cargo_workspace.as_ref() else {
            return;
        };
        let Some(dep_file) = dep_info::for_artifact(executable) else {
            return;
        };
        if !self.cargo_reported.insert(dep_file.clone()) {
            return;
        }
        let inputs = match dep_info::read(&dep_file, workspace) {
            Ok(inputs) => inputs,
            Err(reason) => {
                evidence.unkeyable.insert(reason);
                return;
            }
        };
        evidence.record_environment(inputs.names);
        for path in inputs.paths.into_iter().chain([dep_file]) {
            let kind =
                if !crate::forbidden(&path) && path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    InputKind::DirectoryListing
                } else {
                    InputKind::Content
                };
            self.policy.record(
                evidence,
                trace::Access {
                    kind,
                    path,
                    resolved: None,
                    presence: Presence::Unknown,
                },
            );
        }
    }
}
