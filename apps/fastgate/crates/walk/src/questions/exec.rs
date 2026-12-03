//! The kernel's own reads for an exec: the `#!` interpreter a script names and the loader an ELF
//! program names. No call names them, so the walk reads each executed file's header and asks about
//! each interpreter as an executed file too. A header is read between two stamps of its file, so it
//! belongs to the object the walk found.

use super::Walker;
use crate::Refusal;
use crate::live::{Ending, Live, Spot};
use fastgate_answer::{Kind, LastLink, Stamp};
use fastgate_observe::{
    Act, Question, QuestionLog, Unkeyable, executable_interpreter_file, static_go_cpu_startup,
};
use fastgate_tree::Ask;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// The most interpreters one exec loads: the kernel nests four script interpreters, and the last
/// program may name a loader.
const MAX_INTERPRETERS: usize = 5;

/// Asks about every interpreter the file executed at `spot` loads, in turn.
pub(super) fn interpreters(walker: &mut Walker, spot: &Spot, stamp: Stamp) -> Result<(), Refusal> {
    executable(&spot.path, stamp)?;
    let mut held = (spot.clone(), stamp);
    for _ in 0..MAX_INTERPRETERS {
        let Some(next) = interpreter(walker.live, &held.0, held.1)? else {
            return Ok(());
        };
        let trail = walker.live.resolve(&next, LastLink::Follow)?;
        walker.steps(&trail)?;
        let Ending::Found { spot, stamp } = trail.end else {
            let why = "the interpreter it names is missing".to_owned();
            return Err(Refusal::Interpreter { path: next, why });
        };
        executable(&spot.path, stamp)?;
        let label = walker.collect.observe(&spot, super::present(stamp, None))?;
        walker.collect.ask(&label, Ask::EXEC)?;
        held = (spot, stamp);
    }
    let why = "interpreters nest deeper than the kernel allows".to_owned();
    Err(Refusal::Interpreter {
        path: held.0.path,
        why,
    })
}

/// Whether the header of the file at `spot` is one the kernel cannot run, which an `ENOEXEC` from
/// an exec of it needs.
pub(super) fn unrunnable(live: &Live, spot: &Spot, stamp: Stamp) -> Result<bool, Refusal> {
    executable(&spot.path, stamp)?;
    let header = live.inspect(spot, stamp, true, executable_interpreter_file)?;
    Ok(matches!(header, Err(Unkeyable::UnsupportedOperation(_))))
}

fn executable(path: &std::path::Path, stamp: Stamp) -> Result<(), Refusal> {
    if stamp.kind() == Kind::File && stamp.mode() & 0o111 != 0 {
        Ok(())
    } else {
        Err(Refusal::Interpreter {
            path: path.to_owned(),
            why: "the object is not an executable regular file".to_owned(),
        })
    }
}

/// The interpreter the header of the file at `spot` names, if any.
fn interpreter(live: &Live, spot: &Spot, stamp: Stamp) -> Result<Option<PathBuf>, Refusal> {
    let header = live.inspect(spot, stamp, true, executable_interpreter_file)?;
    header.map_err(|why| Refusal::Interpreter {
        path: spot.path.clone(),
        why: format!("{why:?}"),
    })
}

/// Pending startup opens, confirmed only by the ordinary exec lookup and the same stamped image
/// that enters the shape.
#[derive(Default)]
pub(super) struct GoCpuProbes {
    pending: BTreeMap<u64, u64>,
    verified: BTreeSet<u64>,
    images: BTreeMap<PathBuf, (Stamp, bool)>,
}

impl GoCpuProbes {
    pub(super) fn of(log: &QuestionLog) -> Self {
        let pending = log
            .go_startup_probes()
            .iter()
            .filter_map(|&(exec, open)| {
                let exec = at(log.questions(), exec)?;
                let open = at(log.questions(), open)?;
                matching_probe(exec, open).then_some((exec.order, open.order))
            })
            .collect();
        Self {
            pending,
            ..Self::default()
        }
    }

    pub(super) fn prove(
        &mut self,
        live: &Live,
        exec: u64,
        spot: &Spot,
        stamp: Stamp,
    ) -> Result<(), Refusal> {
        let Some(open) = self.pending.remove(&exec) else {
            return Ok(());
        };
        let cached = self.images.get(&spot.path).copied();
        let accepted = match cached {
            Some((seen, accepted)) if seen == stamp => accepted,
            _ => go_runtime(live, spot, stamp)?,
        };
        self.images.insert(spot.path.clone(), (stamp, accepted));
        if accepted {
            self.verified.insert(open);
        }
        Ok(())
    }

    pub(super) fn is_resource_open(&self, open: u64) -> bool {
        self.verified.contains(&open)
    }
}

fn matching_probe(exec: &Question, open: &Question) -> bool {
    exec.order < open.order
        && exec.act == Act::Exec
        && exec.outcome.is_ok()
        && exec.pid == open.pid
        && open.act == Act::Open
        && open.path == Path::new("/proc/self/mountinfo")
        && open.outcome.is_ok()
}

fn at(questions: &[Question], order: u64) -> Option<&Question> {
    questions
        .binary_search_by_key(&order, |question| question.order)
        .ok()
        .map(|index| &questions[index])
}

fn go_runtime(live: &Live, spot: &Spot, stamp: Stamp) -> Result<bool, Refusal> {
    if stamp.kind() != Kind::File {
        return Ok(false);
    }
    live.inspect(spot, stamp, true, static_go_cpu_startup)
}
