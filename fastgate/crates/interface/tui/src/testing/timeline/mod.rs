//! The story as it goes on for half a minute, one document a second, for moving pictures. A
//! second gives the same document every time, and second 0 is the story itself. In seconds after
//! the story's clock:
//!
//! - 3: notebook's `rust`, over its usual time, passes, and the memory it gives back lets
//!   harbor's `web` start;
//! - 5, 16 and 22: ruff, pydantic and prometheus each answer a gate where nothing changed from
//!   their last passes, as fast as fastgate's public benchmarks measured, and save what their own
//!   test commands took there;
//! - 14: harbor's `api` fails, and the threads it gives back let fastgate's `fastgate` start.
//!
//! The running bars, the machine's last ten minutes and the counts of today go on with them.

mod done;
mod live;

use super::story;
use fastgate_status::{Part, Status};

/// How long the timeline runs.
pub(crate) const SECONDS: u64 = 30;
const SECOND: u64 = 1_000;

/// The story this many seconds after its clock.
pub(crate) fn at(s: u64) -> Status {
    assert!(s <= SECONDS, "the timeline ends at {SECONDS} seconds");
    let mut doc = story();
    if s == 0 {
        return doc;
    }
    later(&mut doc, s * SECOND);
    live::play(&mut doc, s);
    done::play(&mut doc, s);
    doc
}

/// Every part was read this much later.
fn later(doc: &mut Status, by: u64) {
    doc.at_ms += by;
    if let Part::Read(q) = &mut doc.queue {
        q.clock.read_at_ms += by;
    }
    if let Part::Read(share) = &mut doc.share {
        share.clock.read_at_ms += by;
    }
    if let Part::Read(history) = &mut doc.history {
        history.read_at_ms += by;
    }
    if let Some(Part::Read(c)) = &mut doc.commands {
        c.read_at_ms += by;
    }
    if let Some(Part::Read(d)) = &mut doc.disks {
        d.read_at_ms += by;
    }
    if let Part::Read(a) = &mut doc.activity {
        a.read_at_ms += by;
    }
}

#[cfg(test)]
mod tests;
