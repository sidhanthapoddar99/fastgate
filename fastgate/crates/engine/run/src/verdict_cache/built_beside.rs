//! What moves in the files that Git ignores while a target behind a shared step waits, such as what
//! another target of the run makes there.
//!
//! A worker compares what it finds with what the coordinator found after the steps, because a file
//! that somebody edits between the two leaves the target with what the steps made of the old one.
//! A file that no step reads left the steps nothing. Where every step names its `inputs`, that is each
//! ignored file that none of them names, and each one that a build tool writes in its own folder: such
//! a move costs nothing. A step that names no `inputs` may have read anything that was there when it
//! ran, or may have looked for what was not. One that names no `outputs` may have made what was there
//! when it ended and holds something else now, but not what a build tool wrote. So the target starts
//! and keeps no pass, and the run warns when the file was there. A file that a step names in its
//! `inputs` or its command still stops the target, and so do the files that Git does not ignore, a
//! tool and an installed package.

mod rests;

use super::preparation::{Revision, Revisions, Seal};
use super::{Run, around};
use fastgate_cache::declared::{RunInputs, maker};
use fastgate_cache::outputs::{Outputs, Proof};
use fastgate_workspace::config::RunKind;
use fastgate_workspace::select::Pattern;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where the build tools of some targets write in the checkout.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Builds {
    /// The folders that the tools name, relative to the checkout's top.
    folders: BTreeSet<PathBuf>,
    /// The folders that a tool writes in every project, as globs from the project's folder.
    globs: BTreeSet<String>,
}

impl Builds {
    /// Of a target of `kind` whose tool names the `roots`.
    pub(super) fn of(kind: &RunKind, roots: &[PathBuf]) -> Self {
        let globs = around::tool_writes(kind).iter().copied();
        Self {
            folders: roots.iter().cloned().collect(),
            globs: globs.map(str::to_owned).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.globs.is_empty()
    }
}

/// The inputs of a target, to compare where a folder's name or an ignored file moved.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beside {
    builds: Builds,
    /// Of the inputs without the files that no step names, of those that Git ignores or that the
    /// tools write in `builds`.
    digest: [u8; 32],
    /// Of what must stay as it was for a pass, as [`rests::Rests`] takes it, or `None` where that is what
    /// `digest` holds.
    rests: Option<[u8; 32]>,
}

/// Whether a path, relative to the checkout's top, is one to leave out.
pub(super) type Paths = Box<dyn Fn(&Path) -> bool>;

impl Run<'_> {
    /// Where the build tools of the targets that `run` write, as the last look at each found.
    pub fn builds(&self, run: impl Fn(&str) -> bool) -> Builds {
        let mut all = Builds::default();
        for (_, builds) in self.builds.iter().filter(|(target, _)| run(target)) {
            all.folders.extend(builds.folders.iter().cloned());
            all.globs.extend(builds.globs.iter().cloned());
        }
        all
    }

    /// Adds to each of `rows`, the looks after the steps, what its worker compares when something
    /// moved until then. `above` has the steps of the `parts` target above each.
    pub fn look_beside(
        &self,
        rows: &mut Revisions,
        above: &BTreeMap<String, Vec<String>>,
        builds: &Builds,
    ) {
        for (target, row) in rows {
            let of = (&**target, above.get(target).map_or(&[][..], Vec::as_slice));
            if let Ok(row) = row
                && let Some(unread) = self.unread_beside(of, builds, row)
            {
                let rests = self.stays(of, builds);
                row.beside = digest(row, &unread).map(|without| Beside {
                    builds: builds.clone(),
                    digest: without,
                    rests: rests.and_then(|rests| rests.digest(row)),
                });
            }
        }
    }

    /// What the coordinator found after the steps of `seal`, when everything that `target` counts is
    /// still that, but for the ignored files that no step names.
    pub(super) fn moved_unread_alone<'s>(
        &self,
        target: &str,
        seal: &'s Seal,
    ) -> Option<&'s Beside> {
        let beside = seal.beside.as_ref().filter(|_| !seal.blocked())?;
        let row = self.worker_revision(target)?;
        let unread = self.unread_since(target, row, seal)?;
        (digest(row, &unread)? == beside.digest).then_some(beside)
    }

    /// Which paths of `row`, the worker's look at `target`, stop it not when they moved after the
    /// steps of `seal`.
    pub(super) fn unread_since(&self, target: &str, row: &Revision, seal: &Seal) -> Option<Paths> {
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        self.unread_beside((target, above), &seal.beside.as_ref()?.builds, row)
    }

    /// Whether the steps before a target read nothing that moved between its look `was` and its
    /// look `now`, though they ran meanwhile: only the tools of the run's other targets wrote,
    /// and where no step says that it reads. A step that names no `inputs` may have read every
    /// file that counts, so for one of those only folders may have moved.
    pub(super) fn steps_read_no_build(
        &self,
        of: (&str, &[String]),
        (was, now): (&Revision, &Revision),
        builds: &Builds,
    ) -> bool {
        let Some(written) = (!builds.is_empty())
            .then(|| self.written_beside(of, builds))
            .flatten()
        else {
            return false;
        };
        let config = &self.loaded.config;
        let nothing = nothing();
        let unread = match around::unsaid(config, of.1, &config.runs[of.0]) {
            true => &nothing,
            false => &written,
        };
        let same = digest(was, unread).is_some_and(|was| digest(now, unread) == Some(was));
        same && now.paths.moved_only_in(&was.paths, &written)
    }

    /// Whether a path of the look `row` at a target is one that no step names, and that Git ignores or
    /// a tool writes in `builds`. A tool of the project and an installed package are no such path.
    fn unread_beside(
        &self,
        of: (&str, &[String]),
        builds: &Builds,
        row: &Revision,
    ) -> Option<Paths> {
        let written = match builds.is_empty() {
            true => nothing(),
            false => self.written_beside(of, builds)?,
        };
        let named = self.named_by_a_step(of)?;
        let inputs: Arc<RunInputs> = row.look.as_ref()?.shared_inputs();
        Some(Box::new(move |path| {
            written(path) || inputs.loosely_ignored(path) && !named(path)
        }))
    }

    /// Whether a path, relative to the checkout's top, is one that a step of the target names.
    fn named_by_a_step(&self, (target, above): (&str, &[String])) -> Option<Paths> {
        let config = &self.loaded.config;
        let steps = around::steps(config, above, &config.runs[target]);
        let named = steps.iter().flat_map(|(_, step)| &step.inputs);
        let named: Vec<Pattern> = named.map(around::placed).collect();
        let named = maker(&self.loaded.root, &named).ok()?;
        let top = self.place.repo.top.clone();
        Some(Box::new(move |path| named(&top.join(path))))
    }

    fn written_beside(&self, of: (&str, &[String]), builds: &Builds) -> Option<Paths> {
        let top = &self.place.repo.top;
        let roots: Vec<_> = builds.folders.iter().map(|it| top.join(it)).collect();
        let globs: Vec<_> = builds.globs.iter().map(|it| around::written(it)).collect();
        let place = &self.place;
        let prefix = Path::new(&place.repo.prefix);
        let outputs = Outputs::new(top, prefix, &roots, &place.exclude, &globs).ok()?;
        let named = self.named_by_a_step(of)?;
        Some(Box::new(move |path| {
            matches!(outputs.ignored(path), Some(Proof::Tool | Proof::Made)) && !named(path)
        }))
    }
}

fn nothing() -> Paths {
    Box::new(|_| false)
}

/// The digest of the inputs of `row` without what `left_out` accepts.
fn digest(row: &Revision, left_out: &Paths) -> Option<[u8; 32]> {
    let look = row.look.as_ref()?;
    let mut hash = Sha256::new_with_prefix(b"fastgate-beside-builds-v1\0");
    hash.update(look.facts());
    look.inputs().feed_beside(&mut hash, left_out);
    row.paths.feed_beside(&mut hash, left_out);
    Some(hash.finalize().into())
}
