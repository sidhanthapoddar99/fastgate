//! Whether the files that a result rests on are still the ones it saw. It is asked on a thread of
//! its own, because a file can be long and no start waits for it.

use super::numbers::Role;
use super::question::{Files, Proved, Question, Reply};
use super::row::Verdict;
use crate::input::{InputKind, recheck_input};
use fastgate_base::fs::file;
use fastgate_graph::Chosen;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

/// A file that a result rests on, as the result saw it.
pub(super) struct Seen {
    /// `None` when its name is no text, or when another version wrote it.
    pub(super) place: Option<(Role, PathBuf)>,
    pub(super) digest: [u8; 32],
}

/// A result that answers if its files are as they were.
pub(super) struct Candidate {
    pub(super) proved: Proved,
    pub(super) rests: Vec<Seen>,
    /// Asked for only when the answer decides. `None` too in a row of an older version.
    pub(super) verdict: Option<Verdict>,
    /// Stands for all that the result says.
    pub(super) chosen: Chosen,
}

/// Whether a file is as it was when the question was asked.
#[derive(Clone, Copy)]
enum Now {
    Is([u8; 32]),
    /// It may have changed since, or it can not be read.
    Unsure,
}

type Check = (Files, Vec<Candidate>, mpsc::Sender<Reply>);

/// The thread that looks at files.
pub(super) struct Checker(mpsc::Sender<Check>);

impl Checker {
    /// `started` says whether the run has started anything. From then on its own processes write
    /// files. `None` when the system starts no thread any more.
    pub(super) fn new(started: Arc<AtomicBool>) -> Option<Self> {
        let (checks, todo) = mpsc::channel::<Check>();
        let work = move || {
            let mut looks = Looks {
                started: &started,
                known: BTreeMap::new(),
            };
            for (files, candidates, tell) in todo {
                // The run may be over by now.
                let _ = tell.send(looks.judge(&files, candidates));
            }
        };
        let thread = std::thread::Builder::new().name("run-graph-files".into());
        thread.spawn(work).ok()?;
        Some(Self(checks))
    }

    /// The reply to `question`, once it comes.
    pub(super) fn ask(&self, question: &Question, of: Vec<Candidate>) -> mpsc::Receiver<Reply> {
        let (tell, reply) = mpsc::channel();
        // A thread that is gone tells nothing, and the receiver says so.
        let _ = self.0.send((question.files.clone(), of, tell));
        reply
    }
}

struct Looks<'s> {
    started: &'s AtomicBool,
    /// The files that no look of the passes had read.
    known: BTreeMap<(PathBuf, InputKind), Now>,
}

impl Looks<'_> {
    fn judge(&mut self, files: &Files, candidates: Vec<Candidate>) -> Reply {
        let mut why: Option<Reply> = None;
        for candidate in candidates {
            match self.stands(files, &candidate.rests) {
                Ok(()) => return Reply::Proved(Box::new(candidate.proved)),
                // One result that may answer says more than another that does not.
                Err(reply @ Reply::Unknown(_)) => why = Some(reply),
                Err(reply) => why = why.or(Some(reply)),
            }
        }
        why.unwrap_or_else(|| Reply::Unproved("it holds no result".into()))
    }

    /// Whether each of `rests` is as it was. A difference counts for more than a doubt.
    fn stands(&mut self, files: &Files, rests: &[Seen]) -> Result<(), Reply> {
        let mut doubt = None;
        for seen in rests {
            let Some((role, path)) = &seen.place else {
                doubt = doubt.or(Some(
                    "a file with a name that is masked or no text".to_owned(),
                ));
                continue;
            };
            let named = || format!("`{}`", path.display());
            match self.now(files, *role, path) {
                Now::Is(digest) if digest == seen.digest => {}
                Now::Is(_) => {
                    let why = format!("{} is not as its result saw it", named());
                    return Err(Reply::Unproved(why));
                }
                Now::Unsure => doubt = doubt.or_else(|| Some(named())),
            }
        }
        let doubt = doubt.map(|what| {
            let why = format!("{what} may have changed since the run looked at its passes");
            Reply::Unknown(why)
        });
        doubt.map_or(Ok(()), Err)
    }

    fn now(&mut self, files: &Files, role: Role, path: &Path) -> Now {
        let kind = role.looked_at();
        let path = files.root.join(path);
        // The look of the passes, which is from before any start.
        if let Some(digest) = files.stamps.seen(&files.root, path.clone(), kind) {
            return Now::Is(digest);
        }
        let started = self.started;
        let known = self.known.entry((path.clone(), kind));
        *known.or_insert_with(|| read(files, path, role, started))
    }
}

/// Reads the file at `path`, which no look has read. No cell gets the result, because a pass must
/// not be judged by a later moment than its look.
fn read(files: &Files, path: PathBuf, role: Role, started: &AtomicBool) -> Now {
    let kind = role.looked_at();
    let Ok(stamp) = recheck_input(&files.root, path.clone(), kind, None) else {
        return Now::Unsure;
    };
    let is_older = || {
        let meta = path.symlink_metadata().ok()?;
        (meta.is_file() && matches!(kind, InputKind::CompiledBytes | InputKind::NativeContent))
            .then(|| file::changed(&meta))
            .flatten()
            .map(|changed| changed < files.at)
    };
    // The order matters: a start after this question can not have written what was read before it.
    // A retained report lives in an earlier run's log folder, which this run never writes to.
    match role == Role::Report || !started.load(Ordering::SeqCst) || is_older() == Some(true) {
        true => Now::Is(*stamp.digest()),
        false => Now::Unsure,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::declared::Stamps;
    use crate::input::declared_input;

    #[test]
    fn a_retained_report_answers_even_after_a_target_has_started() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("repo");
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(&root).expect("repo");
        std::fs::create_dir_all(&logs).expect("logs");
        let report = logs.join("report.json");
        std::fs::write(&report, b"[{\"id\":\"a\",\"reported\":\"passed\"}]").expect("report");
        let stamp = declared_input(&root, report.clone(), InputKind::NativeContent).expect("stamp");
        let started = AtomicBool::new(true);
        let files = Files::new(&root, Arc::new(Stamps::default()));
        let mut looks = Looks {
            started: &started,
            known: BTreeMap::new(),
        };
        let seen = [Seen {
            place: Some((Role::Report, report.clone())),
            digest: *stamp.digest(),
        }];
        assert_eq!(looks.stands(&files, &seen), Ok(()));

        std::fs::remove_file(&report).expect("remove report");
        let mut looks = Looks {
            started: &started,
            known: BTreeMap::new(),
        };
        assert!(matches!(
            looks.stands(&files, &seen),
            Err(Reply::Unproved(_))
        ));
    }
}
