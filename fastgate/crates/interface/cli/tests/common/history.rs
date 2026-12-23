//! The kept commands of a sample's home, read and written without a run.

use super::Sample;
use fastgate_analytics::commands::{Command, Ended, record_ended};
use fastgate_analytics::{Reader, Store};
use std::path::PathBuf;

impl Sample {
    fn fastgate_home(&self) -> PathBuf {
        self.home.path().join("fastgate")
    }

    /// The store of a home that kept something.
    pub(crate) fn history(&self) -> Reader {
        let reader = fastgate_analytics::timings::open_reader_at(&self.fastgate_home());
        reader.expect("it opens").expect("a history")
    }

    /// Keeps `commands`, as their runs would have.
    pub(crate) fn keep(&self, commands: &[Command]) {
        let located = fastgate_store::Located {
            path: self.fastgate_home(),
            source: fastgate_store::Source::Variable,
        };
        let home = fastgate_store::Home::open(&located).expect("the home");
        let mut store = Store::open(&home).expect("the store");
        for command in commands {
            let ended = Ended {
                command: Some(command),
                ..Ended::default()
            };
            record_ended(&mut store, ended).expect("kept");
        }
    }
}
