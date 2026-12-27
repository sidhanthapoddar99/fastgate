//! A foreign script watch needs an equal script answer in the asking checkout.
//! The worker's receipt is bound to the work, checkout, Git state and invocation.
//! It cannot answer a future invocation or stand in place of the graph's result.

use super::{Asked, Built, Role, Row, bytes, checkout, of_the_system};
use crate::graph::Files;
use crate::key::feed;
use crate::ordinary::Results;
use fastgate_base::fs::{atomic, regular};
use fastgate_workspace::git::routing::Routing;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

impl Row {
    pub fn script_watches(
        mut self,
        root: &Path,
        digest: [u8; 32],
        paths: &BTreeSet<PathBuf>,
    ) -> Self {
        if self.asked != Asked::All
            || matches!(self.built, Built::Group(_))
            || (self.tied != fastgate_graph::Print::ABSENT && self.tied != checkout(root))
        {
            return self;
        }
        let names: BTreeSet<_> = paths
            .iter()
            .map(|p| bytes(p.strip_prefix(root).unwrap_or(p)))
            .collect();
        let mut changed = BTreeSet::new();
        for rest in &self.rests {
            let mut input = rest.clone();
            if names.contains(&rest.path) {
                if rest.role != Role::BuiltFrom {
                    return self;
                }
                input.role = Role::ScriptWatch;
            } else {
                let Ok(name) = std::str::from_utf8(&rest.path) else {
                    return self;
                };
                let path = Path::new(name);
                if path.is_absolute() && !of_the_system(path, root) {
                    return self;
                }
            }
            changed.insert(input);
        }
        if changed
            .iter()
            .filter(|rest| rest.role == Role::ScriptWatch)
            .count()
            == names.len()
            && let Ok(id) = fastgate_base::path::checkout_id(root)
        {
            self.tied = fastgate_graph::Print(id);
            self.rests = changed;
            self.scripts = Some(digest);
        }
        self
    }
}

#[derive(Clone)]
pub(in crate::graph) struct Check {
    invocation: String,
    target: String,
    work: [u8; 16],
    wanted: Arc<OnceLock<[u8; 32]>>,
}

impl Files {
    pub fn for_scripts(&mut self, invocation: &str, target: &str, work: [u8; 16]) {
        self.scripts = Some(Check {
            invocation: invocation.to_owned(),
            target: target.to_owned(),
            work,
            wanted: Arc::default(),
        });
    }

    pub fn wanted_scripts(&self) -> Option<[u8; 32]> {
        self.scripts.as_ref()?.wanted.get().copied()
    }

    pub fn confirm_scripts(mut self, first: &Self) -> Self {
        self.scripts.clone_from(&first.scripts);
        self
    }

    pub(in crate::graph) fn check_scripts(
        &self,
        store: &Results,
        digest: [u8; 32],
    ) -> Result<(), String> {
        let fail = || "the other checkout's build scripts need verification".to_owned();
        let check = self.scripts.as_ref().ok_or_else(fail)?;
        let _ = check.wanted.set(digest);
        let path = receipt(store, &self.root, &check.target);
        let found = regular::read(&path, 32).ok().flatten().ok_or_else(fail)?;
        let state = Routing::of(&self.root).ok_or_else(fail)?.state;
        let expected = seal(
            store,
            &self.root,
            &check.invocation,
            check.work,
            digest,
            state,
        );
        (found == expected).then_some(()).ok_or_else(fail)
    }
}

fn receipt(store: &Results, root: &Path, target: &str) -> PathBuf {
    let mut hash = Sha256::new();
    feed(&mut hash, b"checkout", &bytes(root));
    feed(&mut hash, b"target", target.as_bytes());
    store.folder().join(format!(
        "scripts-{}",
        fastgate_base::hex::encode(hash.finalize())
    ))
}

fn seal(
    store: &Results,
    root: &Path,
    run: &str,
    work: [u8; 16],
    digest: [u8; 32],
    state: [u8; 32],
) -> [u8; 32] {
    let mut hash = Sha256::new();
    feed(&mut hash, b"verified script outputs", &digest);
    feed(&mut hash, b"invocation", run.as_bytes());
    feed(&mut hash, b"checkout", &bytes(root));
    hash.update(work);
    hash.update(state);
    store.keys.for_result(&hash.finalize().into())
}

impl Results {
    pub fn verified_scripts(
        &self,
        root: &Path,
        run: &str,
        target: &str,
        work: [u8; 16],
        digest: [u8; 32],
        state: [u8; 32],
    ) -> bool {
        let path = receipt(self, root, target);
        let bytes = seal(self, root, run, work, digest, state);
        atomic::write_unflushed(&path, &bytes).is_ok()
    }
}
