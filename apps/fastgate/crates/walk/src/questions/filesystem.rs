//! Replay the recorded mount type and flags at the exact path the verified Cargo process asked.

use super::{Walker, cargo, changes};
use crate::Refusal;
use crate::live::{Ending, Step};
use crate::walked::{Present, Seen};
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
        if self.cold_cargo_question(question, path, Some(recorded))? {
            return Ok(());
        }
        self.steps_for(
            &trail,
            cargo::directory_metadata(question, &trail, self.generated),
        )?;
        let seen = Seen::Present(Present::new(*stamp, None).with_filesystem_kind(recorded));
        let label = self.collect.observe(spot, seen)?;
        self.collect.ask(&label, Ask::FILESYSTEM_KIND)?;
        self.verify(question, &trail)
    }

    pub(super) fn cold_cargo_setup(
        &mut self,
        question: &Question,
        path: &Path,
    ) -> Result<bool, Refusal> {
        if question.act == fastgate_observe::Act::ReadLink
            && question.outcome.errno() == Some("EINVAL")
            || question.call == "statx" && question.outcome.is_ok()
        {
            return self.cold_cargo_question(question, path, None);
        }
        Ok(false)
    }

    fn cold_cargo_question(
        &mut self,
        question: &Question,
        path: &Path,
        recorded: Option<FileSystemKind>,
    ) -> Result<bool, Refusal> {
        let Some(mount) = self
            .log
            .and_then(fastgate_observe::QuestionLog::cold_cargo_mount)
        else {
            return Ok(false);
        };
        if !self.cargo
            || !self
                .collect
                .roots()
                .artifact_dirs()
                .any(|root| root == mount.target())
            || recorded.is_none() && path != mount.target()
        {
            return Ok(false);
        }
        let changed = || Refusal::Moved {
            path: path.to_owned(),
        };
        let Some((anchor, mount_id)) = mount
            .checked_anchor(question.order, question.pid, path)
            .map_err(|_| changed())?
        else {
            return Ok(false);
        };
        if recorded.is_some_and(|recorded| mount.filesystem() != recorded) {
            return Err(changed());
        }
        self.artifact_mount(anchor, mount_id, mount.filesystem())?;
        Ok(true)
    }

    fn artifact_mount(
        &mut self,
        anchor: &Path,
        mount: u64,
        recorded: FileSystemKind,
    ) -> Result<(), Refusal> {
        let changed = || Refusal::Moved {
            path: anchor.to_owned(),
        };
        let trail = self.live.resolve(anchor, LastLink::Stop)?;
        let Ending::Found { spot, stamp } = &trail.end else {
            return Err(changed());
        };
        if spot.path != anchor
            || stamp.kind() != Kind::Directory
            || stamp.mount() != mount
            || trail
                .steps
                .iter()
                .any(|step| matches!(step, Step::Link { .. }))
            || self.live.filesystem_kind(spot, stamp)? != recorded
        {
            return Err(changed());
        }
        self.steps(&trail)?;
        let seen = Seen::Present(Present::new(*stamp, None).with_filesystem_kind(recorded));
        let label = self.collect.observe(spot, seen)?;
        self.collect.cold_cargo_mount(&label);
        self.collect.ask(&label, Ask::FILESYSTEM_KIND)
    }
}
