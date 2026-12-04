//! What a write-class call means for the log, decided by how it ended.
//!
//! - A file the run made new and exclusively, with `O_CREAT` and `O_EXCL` or with `O_TMPFILE`,
//!   before it asked anything about its name, is the run's own output and not a question.
//! - An open that can change a file's bytes, with `O_WRONLY`, `O_RDWR` or `O_TRUNC`, of a file the
//!   run did not make, outside declared scratch, refuses the log. The file was there, or may have
//!   been, because an open without `O_EXCL` does not say whether it created the file. Its old
//!   bytes are gone once the run ends, so no later walk can answer what the run saw or kept. A
//!   `truncate` of a named file is the same.
//!
//! The run made a file when an exclusive create made it, or when it is under a directory a
//! successful `mkdir` of the run made. Each is decided by the kernel's name where the call
//! returned a descriptor, and by the spelled path otherwise. A path with `..` is never placed
//! under a directory by its spelling, because only the tree can say where `..` leads.
//!
//! A name the run removed is no longer its own. A name a rename or a link filled with something
//! the run did not make is foreign, even under a directory the run made. When a removed or moved
//! name holds `..`, the log cannot say which of the run's own names it was, so none stays its own.

use super::{Act, Kernel, Question, normal, plain, target};
use crate::Unkeyable;
use crate::trace::{Parsed, writes};
use std::path::{Path, PathBuf};

/// The absolute name one path of a call named, or `None` where the log could not place it.
type Name = Option<PathBuf>;

/// Whether a call stays a question or is the run's own output.
pub(super) enum Made {
    Question,
    Output,
}

pub(super) const REWRITE: &str = "a write to a file the run did not make, outside declared scratch";

pub(super) fn classify(trace: &mut Parsed, question: &Question) -> Made {
    if !question.outcome.is_ok() {
        return Made::Question;
    }
    match question.act {
        Act::Open => open(trace, question),
        Act::Change => {
            change(trace, question);
            Made::Question
        }
        _ => Made::Question,
    }
}

fn open(trace: &mut Parsed, question: &Question) -> Made {
    if !writes::opens_for_writing(&question.flags) {
        return Made::Question;
    }
    let spelled = target(question);
    let file = match &question.kernel {
        Some(Kernel::Path(path) | Kernel::Deleted(path)) => Some(normal(path)),
        Some(Kernel::Object(_) | Kernel::FileSystem { .. }) | None => None,
    };
    if writes::null_sink(&spelled) || file.as_deref().is_some_and(writes::null_sink) {
        return Made::Question;
    }
    if question.flag("O_TMPFILE") {
        return Made::Output;
    }
    if question.flag("O_CREAT") && question.flag("O_EXCL") {
        return create(trace, spelled, file);
    }
    if !["O_WRONLY", "O_RDWR", "O_TRUNC"]
        .into_iter()
        .any(|flag| question.flag(flag))
        || matches!(question.kernel, Some(Kernel::Object(_)))
    {
        return Made::Question;
    }
    if !file.is_some_and(|path| {
        made_by_run(trace, &path)
            || path == spelled
                && matches!(question.kernel, Some(Kernel::Path(_)))
                && trace
                    .questions
                    .as_mut()
                    .and_then(|asked| asked.cargo.as_mut())
                    .is_some_and(|cargo| cargo.writable_input(question, &path))
    }) {
        trace
            .faults
            .insert(Unkeyable::UnsupportedOperation(REWRITE.into()));
    }
    Made::Question
}

/// An exclusive create made a new file. It is an output unless the run asked about it first.
fn create(trace: &mut Parsed, spelled: PathBuf, file: Option<PathBuf>) -> Made {
    let Some(asked) = trace.questions.as_ref() else {
        return Made::Question;
    };
    let named = asked.named(&spelled) || file.as_deref().is_some_and(|path| asked.named(path));
    for path in [Some(spelled), file].into_iter().flatten() {
        own(trace, path);
    }
    if named { Made::Question } else { Made::Output }
}

/// The run made `path` new, so it holds only what the run wrote.
fn own(trace: &mut Parsed, path: PathBuf) {
    if let Some(asked) = trace.questions.as_mut()
        && plain(&path)
    {
        asked.foreign.remove(&path);
        asked.owned.insert(path);
    }
}

fn change(trace: &mut Parsed, question: &Question) {
    let spelled = target(question);
    match question.call {
        "mkdir" | "mkdirat" => own(trace, spelled),
        "truncate" | "truncate64" if !made_by_run(trace, &spelled) => {
            trace
                .faults
                .insert(Unkeyable::UnsupportedOperation(REWRITE.into()));
        }
        _ => {}
    }
}

/// After a successful call that removed, moved or linked names, given each absolute name it
/// named in argument order: a removed name is no longer the run's own, and a name filled with
/// what the run did not make is foreign.
pub(super) fn renamed(trace: &mut Parsed, call: &str, args: &[&str], names: &[Name]) {
    let exchange =
        call == "renameat2" && args.get(4).is_some_and(|f| f.contains("RENAME_EXCHANGE"));
    match (call, names) {
        ("rmdir" | "unlink" | "unlinkat", [name]) => forget(trace, name),
        ("rename" | "renameat" | "renameat2", [from, to]) => {
            let (from_made, to_made) = (made(trace, from), made(trace, to));
            forget(trace, from);
            forget(trace, to);
            if !from_made {
                disown(trace, to);
            }
            if exchange && !to_made {
                disown(trace, from);
            }
        }
        ("link" | "linkat", [from, to]) => {
            let from_made = made(trace, from);
            forget(trace, to);
            if !from_made {
                disown(trace, to);
            }
        }
        _ => {}
    }
}

fn made(trace: &Parsed, name: &Name) -> bool {
    name.as_deref()
        .is_some_and(|path| made_by_run(trace, &normal(path)))
}

/// `name` and everything under it are gone.
fn forget(trace: &mut Parsed, name: &Name) {
    let Some(asked) = trace.questions.as_mut() else {
        return;
    };
    match name.as_deref().map(normal).filter(|path| plain(path)) {
        Some(path) => {
            asked.owned.retain(|owned| !owned.starts_with(&path));
            asked.foreign.retain(|foreign| !foreign.starts_with(&path));
        }
        None => {
            asked.owned.clear();
            asked.foreign.clear();
        }
    }
}

/// `name` holds what the run did not make.
fn disown(trace: &mut Parsed, name: &Name) {
    let Some(asked) = trace.questions.as_mut() else {
        return;
    };
    match name.as_deref().map(normal).filter(|path| plain(path)) {
        Some(path) => {
            asked.foreign.insert(path);
        }
        None => asked.owned.clear(),
    }
}

/// Whether the run made `path`, or it lies in declared scratch. The nearest name above it, or
/// itself, that the log placed decides: one the run made, or a foreign one.
fn made_by_run(trace: &Parsed, path: &Path) -> bool {
    if !plain(path) {
        return false;
    }
    let Some(asked) = trace.questions.as_ref() else {
        return false;
    };
    if asked
        .scratch
        .iter()
        .chain(asked.scratch_evidence.root.iter())
        .any(|root| path != root && path.starts_with(root))
    {
        return true;
    }
    path.ancestors()
        .find_map(|directory| {
            if asked.foreign.contains(directory) {
                Some(false)
            } else {
                asked.owned.contains(directory).then_some(true)
            }
        })
        .unwrap_or(false)
}
