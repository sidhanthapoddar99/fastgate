//! Verifies permitted devices and replays an ENXIO open on the controlling-terminal selector.

use super::Walker;
use crate::{
    Refusal,
    live::{Ending, Live, Spot, Step, Trail},
    walked::{Present, Seen},
};
use fastgate_answer::{LastLink, Stamp};
use fastgate_observe::{Act, Base, Follow, Question, QuestionLog};
use fastgate_tree::{AccessAnswers, AccessMode, Ask};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Whether an ENXIO open is proved to be a controlling-terminal query, independently of its name.
/// The caller supplies a question from the measured log.
pub fn proves_terminal_open(log: &QuestionLog, question: &Question) -> Result<bool, Refusal> {
    let Some(mode) = requested_access(log.no_controlling_terminal(), question) else {
        return Ok(false);
    };
    let mut live = Live::new()?;
    let trail = live.resolve(&question.path, LastLink::Follow)?;
    Ok(open_proof(&live, &question.path, &trail, mode)?.is_some())
}

impl Walker<'_, '_> {
    pub(super) fn kernel_device(
        &self,
        question: &Question,
        trail: &Trail,
    ) -> Result<Option<fastgate_answer::KernelDevice>, Refusal> {
        let Ending::Found { spot, stamp } = &trail.end else {
            return Ok(None);
        };
        if question.act != Act::Open || !question.outcome.is_ok() {
            return Ok(None);
        }
        let unsupported = || Refusal::Unanswered {
            order: question.order,
            call: question.call,
            path: spot.path.clone(),
        };
        if self.live.controlling_terminal_device(spot, stamp)? {
            return Err(unsupported());
        }
        let device = self.live.kernel_device(spot, *stamp)?;
        if device.is_some() && question.kernel.is_none() {
            return Err(unsupported());
        }
        Ok(device)
    }

    pub(super) fn terminal_open(
        &mut self,
        question: &Question,
        trail: &Trail,
    ) -> Result<bool, Refusal> {
        let detached = self.log.is_some_and(QuestionLog::no_controlling_terminal);
        let Some(mode) = requested_access(detached, question) else {
            return Ok(false);
        };
        let Some((spot, stamp, access)) = open_proof(self.live, &question.path, trail, mode)?
        else {
            return Ok(false);
        };
        self.steps(trail)?;
        let seen = Seen::Present(Present::new(*stamp, None).with_access(access));
        let label = self.collect.observe(spot, seen)?;
        let ask = Ask::CONTROLLING_TERMINAL_DEVICE | Ask::access(mode);
        self.collect.ask(&label, ask)?;
        self.verify(question, trail)?;
        Ok(true)
    }
}

fn open_proof<'a>(
    live: &Live,
    path: &Path,
    trail: &'a Trail,
    mode: AccessMode,
) -> Result<Option<(&'a Spot, &'a Stamp, AccessAnswers)>, Refusal> {
    let Some((spot, stamp)) = device(live, path, trail)? else {
        return Ok(None);
    };
    let access = live.access(spot, stamp, Ask::access(mode))?;
    if access.result(mode) != Some(None) {
        return Ok(None);
    }
    Ok(Some((spot, stamp, access)))
}

pub(crate) fn device<'a>(
    live: &Live,
    path: &Path,
    trail: &'a Trail,
) -> Result<Option<(&'a Spot, &'a Stamp)>, Refusal> {
    let Ending::Found { spot, stamp } = &trail.end else {
        return Ok(None);
    };
    let direct = spot.path == path
        && !trail
            .steps
            .iter()
            .any(|step| matches!(step, Step::Link { .. }));
    if direct && live.controlling_terminal_device(spot, stamp)? {
        Ok(Some((spot, stamp)))
    } else {
        Ok(None)
    }
}

fn requested_access(no_controlling_terminal: bool, question: &Question) -> Option<AccessMode> {
    if !no_controlling_terminal
        || question.act != Act::Open
        || !matches!(question.call, "open" | "openat")
        || question.outcome.errno() != Some("ENXIO")
        || !matches!(question.base, Base::Root)
        || question.follow != Follow::Follow
        || question.kernel.is_some()
    {
        return None;
    }
    let path = question.path.as_os_str().as_bytes().strip_prefix(b"/")?;
    if path
        .split(|byte| *byte == b'/')
        .any(|part| matches!(part, b"" | b"." | b".."))
    {
        return None;
    }
    access_mode(&question.flags)
}

fn access_mode(flags: &str) -> Option<AccessMode> {
    let mut open_access = None;
    for flag in flags.split('|') {
        let access = match flag {
            "O_RDONLY" => AccessMode::READ,
            "O_WRONLY" => AccessMode::WRITE,
            "O_RDWR" => AccessMode::from_bits(6).expect("read and write"),
            "O_NONBLOCK" | "O_NOCTTY" | "O_CLOEXEC" | "O_LARGEFILE" => continue,
            _ => return None,
        };
        if open_access.replace(access).is_some() {
            return None;
        }
    }
    open_access
}
