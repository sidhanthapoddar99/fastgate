//! What the build tools of a run's other targets write while a target behind a shared step waits.
//!
//! A worker compares what it finds with what the coordinator found after the steps, because a file
//! that somebody edits between the two leaves the target with what the steps made of the old one.
//! A build tool that writes into its own output folder edits nothing. The first build of a checkout
//! makes that folder, and each later one replaces the programs in it. So such a move stops no
//! target. It costs the pass where a step may have read there: a step that names no `inputs` may
//! have read anything that was there when it ran. A file that a step names still stops the target.

use super::preparation::{Revision, Revisions, Seal};
use super::{Run, around};
use fastgate_cache::declared::{Preparation, maker};
use fastgate_cache::outputs::{Outputs, Proof};
use fastgate_diag::{Diagnostic, codes::run::MAY_NOT_FIT};
use fastgate_workspace::config::RunKind;
use fastgate_workspace::select::Pattern;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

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

/// The inputs of a target, to compare where a folder's name or a build moved.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beside {
    builds: Builds,
    /// Of the inputs without what the tools write in `builds`.
    digest: [u8; 32],
    /// Of all of them, where a step names no `inputs`.
    whole: Option<[u8; 32]>,
}

/// Whether a path, relative to the checkout's top, is one that a tool writes and no step names.
type Written = Box<dyn Fn(&Path) -> bool>;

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
        if builds.is_empty() {
            return;
        }
        for (target, row) in rows {
            let above = above.get(target).map_or(&[][..], Vec::as_slice);
            let config = &self.loaded.config;
            let unsaid = around::unsaid(config, above, &config.runs[target]);
            if let Ok(row) = row
                && let Some(written) = self.written_beside((target, above), builds)
            {
                row.beside = digest(row, &written).map(|without| Beside {
                    builds: builds.clone(),
                    digest: without,
                    whole: unsaid.then(|| digest(row, &nothing())).flatten(),
                });
            }
        }
    }

    /// Whether everything that `target` counts is what the coordinator found after the steps of
    /// `seal`, but for what the tools of the run's other targets write.
    pub(super) fn moved_by_builds_alone(&self, target: &str, seal: &Seal) -> bool {
        let Some(beside) = seal.beside.as_ref().filter(|_| !seal.blocked()) else {
            return false;
        };
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let written = self.written_beside((target, above), &beside.builds);
        self.worker_revision(target)
            .zip(written)
            .and_then(|(row, written)| digest(row, &written))
            .is_some_and(|now| now == beside.digest)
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

    /// Lets `target` start over what [`Self::moved_by_builds_alone`] accepted. Whether its pass can
    /// rest on the steps: not when one of them may have read there.
    pub(super) fn rests_beside_builds(&mut self, target: &str, seal: &Seal) -> bool {
        let config = &self.loaded.config;
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let whole = || {
            let was = seal.beside.as_ref().and_then(|it| it.whole);
            let now = self.worker_revision(target);
            was.is_some() && now.and_then(|row| digest(row, &nothing())) == was
        };
        // A tool's folder that holds nothing that counts gave the steps nothing to read either.
        if !around::unsaid(config, above, &config.runs[target]) || whole() {
            return true;
        }
        let (path, was_there) = self.written_since(target, seal);
        let moved = match was_there {
            true => "changed",
            false => "appeared",
        };
        self.forget(target);
        self.settled.remove(target);
        if was_there {
            self.wrong.push(built_since(&path));
        }
        let why = format!(
            "{path} {moved} after the steps it needs had run, so no pass can say what they read"
        );
        self.refuse(target, why);
        false
    }

    /// What of the tools' files moved since the steps of `target` ended, as shown, and whether
    /// something was there then. A file that was there wins over a new one.
    fn written_since(&self, target: &str, seal: &Seal) -> (String, bool) {
        let bytes = seal.details.as_ref();
        let bytes = bytes.and_then(|file| file.read_checked(Preparation::MAX_DETAILS).ok());
        let moved = self.worker_revision(target).zip(bytes.as_ref());
        let (paths, removed) = moved.map_or_else(
            || (Vec::new(), 1),
            |(row, bytes)| row.paths.worker_changes(bytes),
        );
        let old = |path: &&PathBuf| {
            bytes
                .as_ref()
                .is_some_and(|b| Preparation::indexed(b, path))
        };
        let known = paths.iter().find(old);
        let shown = known.or(paths.first().filter(|_| removed == 0));
        let shown = shown.and_then(|path| self.visible_ignored(path));
        let shown = shown.map_or_else(|| "a build folder".to_owned(), |path| format!("`{path}`"));
        (shown, known.is_some() || removed > 0)
    }

    fn written_beside(
        &self,
        (target, above): (&str, &[String]),
        builds: &Builds,
    ) -> Option<Written> {
        let top = &self.place.repo.top;
        let roots: Vec<_> = builds.folders.iter().map(|it| top.join(it)).collect();
        let globs: Vec<_> = builds.globs.iter().map(|it| around::written(it)).collect();
        let place = &self.place;
        let prefix = Path::new(&place.repo.prefix);
        let outputs = Outputs::new(top, prefix, &roots, &place.exclude, &globs).ok()?;
        let config = &self.loaded.config;
        let steps = around::steps(config, above, &config.runs[target]);
        let named = steps.iter().flat_map(|(_, step)| &step.inputs);
        let named: Vec<Pattern> = named.map(around::placed).collect();
        let named = maker(&self.loaded.root, &named).ok()?;
        let top = top.to_owned();
        Some(Box::new(move |path| {
            matches!(outputs.ignored(path), Some(Proof::Tool | Proof::Made))
                && !named(&top.join(path))
        }))
    }
}

/// What a run says once when the file shown as `path` was built again between its steps and its
/// targets.
fn built_since(path: &str) -> Diagnostic {
    Diagnostic::warning(
        &MAY_NOT_FIT,
        format!(
            "the build of another target changed {path} after a step may have read it, so the \
             results of the targets that need the step may not fit the files as they are now. \
             Name what each step reads in its `inputs`: then only a file among them counts"
        ),
    )
}

fn nothing() -> Written {
    Box::new(|_| false)
}

/// The digest of the inputs of `row` without what `left_out` accepts.
fn digest(row: &Revision, left_out: &Written) -> Option<[u8; 32]> {
    let look = row.look.as_ref()?;
    let mut hash = Sha256::new_with_prefix(b"fastgate-beside-builds-v1\0");
    hash.update(look.facts());
    look.inputs().feed_beside(&mut hash, left_out);
    row.paths.feed_beside(&mut hash, left_out);
    Some(hash.finalize().into())
}
