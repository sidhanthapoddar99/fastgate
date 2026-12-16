//! A completed write before every read can supply the final bytes. A prior
//! read needs the same starting digest. Keep the order across build checkpoints.

use rustix::fs::inotify::{ReadFlags, WatchFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Order(BTreeMap<PathBuf, State>);

#[derive(Clone, Copy)]
enum State {
    Writing,
    Written,
    Input,
    Generated,
    Rewritten,
}

pub(super) fn flags() -> WatchFlags {
    WatchFlags::ACCESS
        | WatchFlags::CLOSE_NOWRITE
        | WatchFlags::MODIFY
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::DELETE
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::ATTRIB
}

impl Order {
    pub(super) fn record(&mut self, path: &Path, event: ReadFlags) -> Result<bool, String> {
        use State::*;
        let before = self.0.get(path).copied();
        let read = matches!(event, ReadFlags::ACCESS | ReadFlags::CLOSE_NOWRITE);
        let changed = || {
            format!(
                "ignored input `{}` changed during the command",
                path.display()
            )
        };
        let next = match (before, event) {
            (_, ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::IGNORED) => {
                return Err(changed());
            }
            (Some(Rewritten), _) => Rewritten,
            (Some(Writing), _) if read => return Err(changed()),
            (Some(Written | Generated), _) if read => Generated,
            (_, _) if read => Input,
            (
                Some(Input | Generated),
                ReadFlags::MODIFY
                | ReadFlags::ATTRIB
                | ReadFlags::CLOSE_WRITE
                | ReadFlags::DELETE
                | ReadFlags::MOVED_FROM
                | ReadFlags::MOVED_TO,
            ) => Rewritten,
            (_, ReadFlags::MODIFY) => Writing,
            (Some(Writing), ReadFlags::CLOSE_WRITE) => Written,
            (_, ReadFlags::CLOSE_WRITE | ReadFlags::ATTRIB) => return Ok(false),
            (_, ReadFlags::DELETE | ReadFlags::MOVED_FROM | ReadFlags::MOVED_TO) => {
                self.0.remove(path);
                return Ok(false);
            }
            _ => {
                return Err(format!(
                    "lost the read order for `{}` ({event:?})",
                    path.display()
                ));
            }
        };
        self.0.insert(path.to_owned(), next);
        Ok(read)
    }

    pub(super) fn outputs(self) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
        let mut generated = BTreeSet::new();
        let mut rewritten = BTreeSet::new();
        for (path, state) in self.0 {
            match state {
                State::Generated => {
                    generated.insert(path);
                }
                State::Rewritten => {
                    rewritten.insert(path);
                }
                State::Input | State::Writing | State::Written => {}
            }
        }
        (generated, rewritten)
    }
}
