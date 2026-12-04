//! Replays access probes without opening a regular file or inferring rights from mode bits.

use super::{Found, Miss, Present, Seen, Walker, miss_of};
use crate::{
    Refusal,
    live::{Ending, Trail},
};
use fastgate_observe::{AccessRequest, Question};
use fastgate_tree::{AccessMode, Ask};
use rustix::io::Errno;

impl Walker<'_, '_> {
    pub(super) fn writable_input_access(
        &mut self,
        question: &Question,
        trail: &Trail,
        found: Found,
    ) -> Result<Ask, Refusal> {
        let (Found::Object(fastgate_answer::Kind::File), Ending::Found { spot, stamp }) =
            (found, &trail.end)
        else {
            return Err(miss_of(question, trail, found, Miss::Mismatch));
        };
        let mode = AccessMode::from_bits(AccessMode::READ.bits() | AccessMode::WRITE.bits())
            .expect("read and write access");
        let ask = Ask::access(mode);
        let access = self.live.access(spot, stamp, ask)?;
        if access
            .result(mode)
            .expect("answer for the requested mask")
            .is_some()
        {
            return Err(miss_of(question, trail, found, Miss::Mismatch));
        }
        self.collect.observe(
            spot,
            Seen::Present(Present::new(*stamp, None).with_access(access)),
        )?;
        Ok(ask)
    }

    pub(super) fn access(
        &mut self,
        question: &Question,
        trail: &Trail,
        found: Found,
    ) -> Result<Option<Ask>, Refusal> {
        if !question.is_access() {
            return Ok(None);
        }
        let Some(request) = question.access_request() else {
            return Err(miss_of(question, trail, found, Miss::Unanswered));
        };
        let (Found::Object(_), Ending::Found { spot, stamp }) = (found, &trail.end) else {
            return Ok(None);
        };
        let AccessRequest::Permission(mode) = request else {
            return if question.outcome.is_ok() {
                Ok(Some(Ask::EXISTS))
            } else {
                Err(miss_of(question, trail, found, Miss::Mismatch))
            };
        };
        let ask = Ask::access(mode);
        let access = self.live.access(spot, stamp, ask)?;
        let outcome = access.result(mode).expect("answer for the requested mask");
        if outcome.map(access_errno) != question.outcome.errno() {
            return Err(miss_of(question, trail, found, Miss::Mismatch));
        }
        self.collect.observe(
            spot,
            Seen::Present(Present::new(*stamp, None).with_access(access)),
        )?;
        Ok(Some(ask))
    }
}

fn access_errno(errno: fastgate_tree::Errno) -> &'static str {
    match Errno::from_raw_os_error(errno.get()) {
        Errno::ACCESS => "EACCES",
        Errno::PERM => "EPERM",
        Errno::ROFS => "EROFS",
        _ => unreachable!("the live access query only returns permission errors"),
    }
}
