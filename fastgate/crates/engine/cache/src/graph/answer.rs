//! The result that answers a run in which the graph decides. The run waits for it, and looks at the
//! files that the result rests on by itself, in the way that it looks at those of a pass.

use super::beside::Beside;
use super::desk::{Said, Step};
use super::files::{Candidate, Seen};
use super::looking::Looked;
use super::numbers::Role;
use super::question::{Files, Proved, Question, Reply};
use super::row::{CheckFiles, Verdict};
use crate::declared::Hints;
use crate::input::InputStamp;
use crate::ordinary::{CaseNames, Results, verify_artifacts};
use fastgate_graph::Chosen;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

/// A green that answers, with the files that it rests on beside its work, which are as it saw them.
#[derive(Clone)]
pub struct Answer {
    pub proved: Proved,
    pub verdict: Verdict,
    pub artifacts: Vec<InputStamp>,
    chosen: Chosen,
}

impl Answer {
    /// Whether both are one result, and so name the same cases.
    pub fn is(&self, other: &Self) -> bool {
        self.chosen == other.chosen
    }
}

/// What the looks of one run know of the files that results rest on, so that none is read again that
/// did not change. The stamps of the last run are read when the first file needs one.
#[derive(Default)]
pub struct ReadFiles(Mutex<Option<Kept>>);

#[derive(Default)]
struct Kept {
    stored: Hints,
    /// Those that this run took and that are not stored yet.
    new: Hints,
}

impl ReadFiles {
    /// `seen` as stamps, each with what vouches for the file it names, where a look has it.
    fn stamps(&self, store: &Results, files: &Files, seen: &[Seen]) -> Option<Vec<InputStamp>> {
        let bare = |seen: &Seen| {
            let (role, path) = seen.place.clone()?;
            let kind = role.looked_at();
            Some(InputStamp::listed((path, kind), seen.digest, Vec::new()))
        };
        let all: Vec<_> = seen.iter().map(bare).collect::<Option<_>>()?;
        let is_read = |stamp: &InputStamp| {
            let (path, kind) = stamp.key();
            let seen = files.stamps.seen(&files.root, files.root.join(path), kind);
            seen.is_some()
        };
        if all.iter().all(is_read) {
            return Some(all);
        }
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let kept = kept.get_or_insert_with(|| Kept {
            stored: store.hints_beside(&files.root),
            new: Hints::new(),
        });
        let vouched = all.into_iter().map(|bare| {
            let (path, kind) = bare.key();
            let key = (path.to_owned(), kind);
            let known = kept.new.get(&key).or_else(|| kept.stored.get(&key));
            let known = known.filter(|known| known.digest() == bare.digest());
            known.cloned().unwrap_or(bare)
        });
        Some(vouched.collect())
    }

    /// Keeps what the look `files` saw of `artifacts`.
    fn learn(&self, files: &Files, artifacts: &[InputStamp]) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Where nothing was asked for, a pass has read them all, and it vouches for them itself.
        let Some(kept) = &mut *kept else {
            return;
        };
        for stamp in artifacts {
            let (path, kind) = stamp.key();
            let cell = files.stamps.cell(&files.root, files.root.join(path), kind);
            if let Some(Ok(now)) = cell.get() {
                let now = now.clone().relative_to(&files.root);
                let (path, kind) = now.key();
                kept.new.insert((path.to_owned(), kind), now);
            }
        }
    }

    /// Keeps what the looks of the checkout at `root` learned for the next run.
    pub fn store(&self, store: &Results, root: &Path) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(kept) = &mut *kept {
            let new = std::mem::take(&mut kept.new);
            let all = store.keep_hints_beside(root, &kept.stored, new.values());
            kept.stored = all.unwrap_or_else(|| std::mem::take(&mut kept.stored));
        }
    }
}

impl Beside {
    /// The newest result that answers `question` and whose files are as it saw them, or why there is
    /// none. The run waits for it.
    pub fn answer(
        &self,
        question: Question,
        (store, known): (&Results, &ReadFiles),
    ) -> Result<Answer, Reply> {
        let files = question.files.clone();
        let looked = match self.ask(Step::Answer(Box::new(question))) {
            Some(Said::Looked(looked)) => looked,
            _ => return Err(Reply::Unknown("the run graph did not answer".into())),
        };
        resolve_looked(looked, &files, (store, known))
    }

    /// Batch version of [`Self::answer`] for many questions in one graph lookup.
    pub fn answers(
        &self,
        questions: Vec<Question>,
        (store, known): (&Results, &ReadFiles),
    ) -> Vec<Result<Answer, Reply>> {
        if questions.is_empty() {
            return Vec::new();
        }
        let files: Vec<_> = questions.iter().map(|q| q.files.clone()).collect();
        let looked = match self.ask(Step::Answers(questions)) {
            Some(Said::LookedMany(many)) if many.len() == files.len() => many,
            _ => {
                return (0..files.len())
                    .map(|_| Err(Reply::Unknown("the run graph did not answer".into())))
                    .collect();
            }
        };
        looked
            .into_iter()
            .zip(&files)
            .map(|(entry, f)| resolve_looked(entry, f, (store, known)))
            .collect()
    }

    /// Whether each of `answers` still counts, all from one moment in which nobody writes. So no
    /// failure that came between the looks at two of them is missed.
    pub fn accept(&self, answers: &[&Answer]) -> Vec<bool> {
        let chosen = answers.iter().map(|answer| answer.chosen).collect();
        match self.ask(Step::Accept(chosen)) {
            Some(Said::Accepted(accepted)) if accepted.len() == answers.len() => accepted,
            _ => vec![false; answers.len()],
        }
    }

    /// The names of the cases in the result `proved`. `None` when one of them is masked.
    pub fn cases_of(&self, proved: &Proved) -> Option<CaseNames> {
        let mut names = CaseNames::default();
        for (role, name) in self.names(proved)? {
            match role {
                Role::Passed => names.passed.push(name),
                Role::Skipped => names.skipped.push(name),
                _ => {}
            }
        }
        Some(names)
    }

    /// A masked or ambiguous path cannot answer a later check.
    pub fn checked_files(&self, proved: &Proved) -> Option<CheckFiles> {
        let mut files = CheckFiles::default();
        for (role, name) in self.names(proved)? {
            let group = match role {
                Role::Covered => &mut files.covered,
                Role::LeftOut => &mut files.left_out,
                Role::Unreported => &mut files.unknown,
                _ => return None,
            };
            group.insert(name);
        }
        Some(files)
    }

    fn names(&self, proved: &Proved) -> Option<Vec<(Role, String)>> {
        match self.ask(Step::Names(proved.list)) {
            Some(Said::Names(names)) => names,
            _ => None,
        }
    }
}

/// Resolves one [`Looked`] graph response by verifying the files each candidate rests on.
fn resolve_looked(
    looked: Looked,
    files: &Files,
    (store, known): (&Results, &ReadFiles),
) -> Result<Answer, Reply> {
    let candidates = match looked {
        Looked::IfStill(candidates) => candidates,
        Looked::Said(reply) => return Err(reply),
    };
    let mut why = None;
    for candidate in candidates {
        match stands(candidate, files, (store, known)) {
            Ok(answer) => return Ok(answer),
            Err(not) => _ = why.get_or_insert(not),
        }
    }
    let why = why.unwrap_or_else(|| Reply::NO_RESULT.to_owned());
    Err(Reply::Unproved(why))
}

/// `candidate` as the answer, when each file that it rests on is as it saw it.
fn stands(
    candidate: Candidate,
    files: &Files,
    (store, known): (&Results, &ReadFiles),
) -> Result<Answer, String> {
    const UNNAMED: &str = "a file with a name that is masked or no text may have changed since";
    let Candidate {
        scripts,
        proved,
        mut rests,
        verdict,
        chosen,
    } = candidate;
    if scripts.is_some() {
        rests.retain(|seen| !matches!(seen.place, Some((Role::ScriptWatch, _))));
    }
    let artifacts = known.stamps(store, files, &rests).ok_or(UNNAMED)?;
    let checked = verify_artifacts(&files.root, &files.stamps, artifacts.clone());
    // A file that is another one now was read all the same.
    known.learn(files, &artifacts);
    checked?;
    if let Some(digest) = scripts {
        files.check_scripts(store, digest)?;
    }
    Ok(Answer {
        proved,
        verdict,
        artifacts,
        chosen,
    })
}
