//! The layout's entries as they are on disk, looked at without following a link. A fault in one
//! entry is a finding on that entry, so the rest of the home is still described.

use super::{Entry, State, as_warning};
use fastgate_base::fs::io_fault;
use fastgate_diag::Diagnostic;
use fastgate_store::fault;
use fastgate_store::{Area, Kind};
use std::io::ErrorKind;
use std::path::Path;

/// How to fill in the entries.
pub(super) enum Look {
    /// The home does not exist: every entry is absent.
    Absent,
    /// The home's format is one this build cannot use or tell: nothing is looked at.
    Skip,
    Probe,
}

/// Every entry of the layout under `root`, with a finding for each fault.
pub(super) fn all(root: &Path, look: Look, findings: &mut Vec<Diagnostic>) -> Vec<Entry> {
    Area::ALL
        .iter()
        .map(|area| {
            let state = match look {
                Look::Absent => State::Absent,
                Look::Skip => State::NotChecked,
                Look::Probe => {
                    let (state, finding) = probe(&area.path(root), area.kind());
                    findings.extend(finding);
                    state
                }
            };
            Entry {
                name: area.name(),
                kind: area.kind(),
                owner: area.owner(),
                holds: area.holds(),
                state,
            }
        })
        .collect()
}

/// What is at `path`, compared with the kind the layout wants, and the finding when it is wrong. A
/// read error is unreadable, never absent.
fn probe(path: &Path, want: Kind) -> (State, Option<Diagnostic>) {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return (State::Absent, None),
        Err(e) => {
            return (
                State::Unreadable,
                Some(as_warning(*io_fault(path, "read", &e))),
            );
        }
    };
    let wrong = |state, what: &str| (state, Some(as_warning(*fault::wrong_kind(path, what))));
    if meta.file_type().is_symlink() {
        return wrong(
            State::Link,
            "a link; entries below the home's root may not be links",
        );
    }
    let right = match want {
        Kind::File => meta.is_file(),
        Kind::Dir | Kind::PerProject => meta.is_dir(),
    };
    if right {
        (State::Present, None)
    } else {
        let what = match want {
            Kind::File => "not a regular file",
            Kind::Dir | Kind::PerProject => "not a folder",
        };
        wrong(State::WrongKind, what)
    }
}
