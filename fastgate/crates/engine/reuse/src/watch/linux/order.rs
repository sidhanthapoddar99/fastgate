//! A rewritten output may contribute its final bytes only when its writer
//! finished before any read. Keep the order across build checkpoints.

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
            (Some(Writing), _) if read => return Err(changed()),
            (Some(Written | Generated), _) if read => Generated,
            (_, _) if read => Input,
            (Some(Input | Generated), _) => return Err(changed()),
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

    pub(super) fn generated(self) -> BTreeSet<PathBuf> {
        self.0
            .into_iter()
            .filter_map(|(path, state)| matches!(state, State::Generated).then_some(path))
            .collect()
    }
}
