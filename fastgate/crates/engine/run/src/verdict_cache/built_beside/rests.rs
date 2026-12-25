//! Whether the pass of a target can rest on its steps, though ignored files moved after them that no
//! step names.

use super::super::preparation::{Revision, Seal};
use super::super::{Run, around};
use super::{Beside, Builds, Paths, digest, nothing};
use fastgate_cache::declared::Preparation;
use fastgate_diag::{Diagnostic, codes::run::MAY_NOT_FIT};
use std::path::{Path, PathBuf};

/// Between the words before it and after it, what a reason says of a new file.
const NEW: &str = " appeared after the recipes it needs had run, and a recipe that names no \
                   `reads` may have looked for it";

impl Run<'_> {
    /// What the pass of a target rests on beside [`Self::unread_beside`], where a step does not say
    /// all that it reads or makes.
    pub(super) fn stays(&self, of: (&str, &[String]), builds: &Builds) -> Option<Rests> {
        let (config, run) = (&self.loaded.config, &self.loaded.config.runs[of.0]);
        if around::unsaid(config, of.1, run) {
            return Some(Rests::OnAllRead);
        }
        let written = || self.written_beside(of, builds).unwrap_or_else(nothing);
        around::unmade(config, of.1, run).then(|| Rests::OnAllMadeBut(written()))
    }

    /// Lets `target` start over what [`Self::moved_unread_alone`] accepted. Whether its pass can rest
    /// on the steps: not when one of them may have read there, looked there or made it.
    pub(in crate::verdict_cache) fn rests_beside(
        &mut self,
        target: &str,
        beside: &Beside,
        seal: &Seal,
    ) -> bool {
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let Some(rests) = self.stays((target, above), &beside.builds) else {
            return true;
        };
        let now = self.worker_revision(target);
        let now = now.and_then(|row| rests.digest(row));
        let Moved { path, was_there } = self.moved_since(target, seal, &rests);
        let read = matches!(rests, Rests::OnAllRead);
        // A folder that holds nothing that counts gave the steps nothing to read either. What is
        // new came after all of them, so none of them made it.
        if now.is_some() && now == beside.rests || !read && !was_there {
            return true;
        }
        let shown = path.as_deref().and_then(|path| self.visible_ignored(path));
        let shown = shown.map_or_else(|| "an ignored file".to_owned(), |path| format!("`{path}`"));
        let hint = path.as_deref();
        let hint = hint.and_then(|path| self.fastignore_hint(path, was_there, seal, target));
        let hint = hint.map_or_else(String::new, |hint| format!(" {hint}"));
        let last = self.decisions.get(target).map(|(_, note)| &note.last_why);
        let again = last.is_some_and(|last| last.contains(NEW));
        self.forget(target);
        self.settled.remove(target);
        self.wrong.extend(match (was_there, read) {
            (true, true) => Some(read_and_changed(&shown)),
            (true, false) => Some(made_and_changed(&shown, &hint)),
            (false, _) => again.then(|| new_each_time(target, &shown)),
        });
        self.refuse(target, reason(&shown, (was_there, read), &hint));
        false
    }

    /// The `.fastignore` advice for the file at `path`, or for the new folder that holds it.
    fn fastignore_hint(
        &self,
        path: &Path,
        was_there: bool,
        seal: &Seal,
        target: &str,
    ) -> Option<String> {
        let paths = [path.to_owned()];
        let folder = || {
            let bytes = seal.details.as_ref()?;
            let bytes = bytes.read_checked(Preparation::MAX_DETAILS).ok()?;
            let row = self.worker_revision(target)?;
            row.paths.new_folders(&bytes, &paths).into_iter().next()
        };
        let folder = (!was_there).then(folder).flatten();
        let hint = self.place.exclude.hint(folder.unwrap_or(path))?;
        (!self.redactor().protects(&hint)).then_some(hint)
    }

    /// What moved since the steps of `target` ended, of what its pass `rests` on. A file that was
    /// there then wins over a new one.
    fn moved_since(&self, target: &str, seal: &Seal, rests: &Rests) -> Moved {
        let bytes = seal.details.as_ref();
        let bytes = bytes.and_then(|file| file.read_checked(Preparation::MAX_DETAILS).ok());
        let moved = self.worker_revision(target).zip(bytes.as_ref());
        let (paths, removed) = moved.map_or_else(
            || (Vec::new(), 1),
            |(row, bytes)| row.paths.worker_changes(bytes),
        );
        let mut paths = paths.iter().filter(|path| rests.holds(path)).peekable();
        let first = paths.peek().copied();
        let known = paths.find(|path| {
            let bytes = bytes.as_ref();
            bytes.is_some_and(|bytes| Preparation::indexed(bytes, path))
        });
        Moved {
            path: known.or(first.filter(|_| removed == 0)).cloned(),
            was_there: known.is_some() || removed > 0,
        }
    }
}

/// Why no pass rests on the steps, when the ignored file shown as `path` moved after them.
fn reason(path: &str, (was_there, read): (bool, bool), hint: &str) -> String {
    match (was_there, read) {
        (true, true) => format!(
            "{path} changed after the recipes it needs had run, so no pass can say what they read"
        ),
        (true, false) => format!(
            "{path} changed after the recipes it needs had run, and a recipe that names no \
             `writes` may have made it"
        ),
        (false, _) => format!("{path}{NEW}.{hint}"),
    }
}

/// What a run says once when the ignored file shown as `path` changed after a step may have read it.
fn read_and_changed(path: &str) -> Diagnostic {
    Diagnostic::warning(
        &MAY_NOT_FIT,
        format!(
            "{path} changed after a recipe may have read it, so the results of the targets that \
             need the recipe may not fit the files as they are now. Name what each recipe reads in \
             its `reads`: then only a file among them counts"
        ),
    )
}

/// What a run says once when the ignored file shown as `path` changed after a step may have made it.
fn made_and_changed(path: &str, hint: &str) -> Diagnostic {
    Diagnostic::warning(
        &MAY_NOT_FIT,
        format!(
            "{path} changed after a recipe may have made it, so the results of the targets that \
             need the recipe may not fit what it made.{hint} If a recipe makes it, let nothing \
             else write it, or name it in the `writes` of the recipe"
        ),
    )
}

/// What a run says when a new file cost `target` its pass in the run before too.
fn new_each_time(target: &str, path: &str) -> Diagnostic {
    Diagnostic::warning(
        &MAY_NOT_FIT,
        format!(
            "{path} is new after the recipes that `{target}` needs, as in the run before, so \
             `{target}` keeps no pass: a recipe that names no `reads` may have looked for it. Name \
             what each recipe reads in its `reads`: then only a file among them counts"
        ),
    )
}

/// What must still be there after the steps for the pass of a target, where they do not say it.
pub(super) enum Rests {
    /// Each input, because a step may have read any.
    OnAllRead,
    /// What each ignored file holds, because a step may have made it, but not one that a build tool
    /// wrote, as this tells.
    OnAllMadeBut(Paths),
}

impl Rests {
    pub(super) fn digest(&self, row: &Revision) -> Option<[u8; 32]> {
        match self {
            Self::OnAllRead => digest(row, &nothing()),
            Self::OnAllMadeBut(written) => {
                Some(row.look.as_ref()?.inputs().ignored_beside(written))
            }
        }
    }

    fn holds(&self, path: &Path) -> bool {
        match self {
            Self::OnAllRead => true,
            Self::OnAllMadeBut(written) => !written(path),
        }
    }
}

/// What moved between two looks at a target.
struct Moved {
    /// `None` when it is gone, or when nobody can name it.
    path: Option<PathBuf>,
    was_there: bool,
}
