//! Replay the recorded mount type and flags at the exact path the verified Cargo process asked.

use super::{Walker, cargo, changes};
use crate::live::{Ending, Step};
use crate::walked::{Present, Seen};
use crate::{CargoGeneratedOpens, Refusal};
use fastgate_answer::{Kind, LastLink};
use fastgate_observe::Question;
use fastgate_tree::{Ask, FileSystemKind};
use std::path::Path;

impl Walker<'_, '_> {
    pub(super) fn filesystem(
        &mut self,
        question: &Question,
        path: &Path,
        magic: u64,
        flags: u64,
        generated: &[CargoGeneratedOpens],
    ) -> Result<(), Refusal> {
        let unanswerable = || Refusal::Unanswered {
            order: question.order,
            call: question.call,
            path: path.to_owned(),
        };
        if !matches!(question.call, "statfs" | "statfs64") || !question.outcome.is_ok() {
            return Err(unanswerable());
        }
        let trail = self.live.resolve(path, LastLink::Stop)?;
        let Ending::Found { spot, stamp } = &trail.end else {
            return Err(unanswerable());
        };
        if spot.path != changes::normal(path)
            || !matches!(stamp.kind(), Kind::File | Kind::Directory)
            || trail
                .steps
                .iter()
                .any(|step| matches!(step, Step::Link { .. }))
        {
            return Err(unanswerable());
        }
        let recorded = FileSystemKind { magic, flags };
        if self.live.filesystem_kind(spot, stamp)? != recorded {
            return Err(Refusal::Moved {
                path: path.to_owned(),
            });
        }
        self.steps_for(
            &trail,
            cargo::directory_metadata(question, &trail, generated),
        )?;
        let seen = Seen::Present(Present::new(*stamp, None).with_filesystem_kind(recorded));
        let label = self.collect.observe(spot, seen)?;
        self.collect.ask(&label, Ask::FILESYSTEM_KIND)?;
        self.verify(question, &trail)
    }
}
