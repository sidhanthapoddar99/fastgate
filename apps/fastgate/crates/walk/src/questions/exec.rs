//! The kernel's own reads for an exec: the `#!` interpreter a script names and the loader an ELF
//! program names. No call names them, so the walk reads each executed file's header and asks about
//! each interpreter as an executed file too. A header is read between two stamps of its file, so it
//! belongs to the object the walk found.

use super::Walker;
use crate::Refusal;
use crate::live::{Ending, Live, Spot};
use fastgate_answer::{Kind, LastLink, Stamp};
use fastgate_observe::{Unkeyable, executable_interpreter_file};
use fastgate_tree::Ask;
use std::path::PathBuf;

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
