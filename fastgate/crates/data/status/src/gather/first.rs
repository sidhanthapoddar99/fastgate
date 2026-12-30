//! The first document of a live view: what needs no wait, so a page has its numbers at once.

use super::{Gatherer, Live};
use crate::doc::{NOT_READ, Part, Status};
use fastgate_base::time::now_ms;
use std::time::Instant;

impl Gatherer {
    /// The store, the config and what fastgate can use here. The machine, the queue, the share,
    /// the disks, the build folders, the suggestions and the vulnerabilities say [`NOT_READ`]: the processor's use
    /// needs two readings a moment apart, and each of the others may wait for another program.
    pub fn first(&mut self) -> Status {
        let now = Instant::now();
        let at_ms = now_ms();
        self.refresh_slow(now, at_ms);
        self.refresh_store(now, at_ms);
        let live = Live {
            machine: not_read(),
            queue: not_read(),
            share: not_read(),
            builds: not_read(),
            disks: not_read(),
            insights: not_read(),
            vulnerabilities: not_read(),
            secrets: not_read(),
            temporary: not_read(),
        };
        self.document(live, now, at_ms)
    }
}

fn not_read<T>() -> Part<T> {
    Part::None {
        why: NOT_READ.into(),
    }
}

#[cfg(test)]
mod tests {
    use crate::gather::{Disk, Gatherer, Setup};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    #[test]
    fn the_first_document_waits_for_nothing_and_says_what_is_still_coming() {
        let home = tempfile::tempdir().unwrap();
        let mut g = Gatherer::new(Setup {
            home: Ok(home.path().to_owned()),
            folder: PathBuf::from("/"),
            config: None,
            version: "0.0.0".into(),
            disk: Disk::Background,
            whole: false,
            runs: crate::gather::Runs::Setting,
        });
        // The abilities start a helper, whose time is not this test's subject.
        g.capabilities = Some(Vec::new());
        let began = Instant::now();
        let first = g.first();
        assert!(
            began.elapsed() < Duration::from_millis(200),
            "{:?}",
            began.elapsed()
        );
        assert!(first.machine.is_coming() && first.queue.is_coming() && first.share.is_coming());
        assert!(first.disks.is_coming());
        assert!(first.secrets.as_ref().is_some_and(crate::Part::is_coming));
        assert!(
            !first.commands.is_coming(),
            "the store was read, and it holds nothing"
        );
        assert!(first.recent.is_empty(), "nothing was measured yet");
        let second = g.gather();
        assert!(second.machine.read().is_some());
        assert_eq!(second.recent.len(), 1);
    }
}
