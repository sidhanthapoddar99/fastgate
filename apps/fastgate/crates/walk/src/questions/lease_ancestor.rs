//! Only explicit stat calls on the proved lease path's persistent ancestors get identity answers.

use super::{Walker, changes};
use crate::Refusal;
use crate::live::{Ending, Step, Trail};
use fastgate_answer::{Kind, lease_ancestor_path, shared_temp_path};
use fastgate_observe::{Act, Question, QuestionLog};
use fastgate_tree::Ask;
use std::path::Path;

pub(crate) fn ancestors(scratch: &Path) -> impl Iterator<Item = &Path> {
    scratch
        .parent()
        .and_then(Path::parent)
        .into_iter()
        .flat_map(Path::ancestors)
        .filter(|path| lease_ancestor_path(path))
}

impl Walker<'_, '_> {
    pub(super) fn is_lease_ancestor(&self, path: &Path) -> bool {
        let scratch = self.log.and_then(ephemeral_scratch);
        scratch
            .and_then(Path::parent)
            .and_then(Path::parent)
            .is_some_and(|parent| parent.starts_with(path))
            && lease_ancestor_path(path)
    }

    pub(super) fn lease_ancestor(
        &self,
        question: &Question,
        trail: &Trail,
        direct: bool,
    ) -> Result<Option<Ask>, Refusal> {
        let path = trail.end.path();
        let stable_shared_temp =
            shared_temp_path(path) && self.log.is_some_and(QuestionLog::stable_private_scratch);
        if matches!(question.act, Act::Open | Act::List)
            && (stable_shared_temp || self.is_lease_ancestor(path))
        {
            return Err(unanswered(question, path));
        }
        if self.private_scratch.is_none() || !direct || !explicit_stat(question) {
            return Ok(None);
        }
        let spelling = changes::normal(&changes::spelled(question));
        if !self.is_lease_ancestor(&spelling) {
            return Ok(None);
        }
        if path == spelling
            && matches!(&trail.end, Ending::Found { stamp, .. } if stamp.kind() == Kind::Directory)
            && !trail
                .steps
                .iter()
                .any(|step| matches!(step, Step::Link { .. }))
        {
            Ok(Some(Ask::LEASE_ANCESTOR_STAT))
        } else {
            Err(unanswered(question, path))
        }
    }
}

pub(crate) fn ephemeral_scratch(log: &QuestionLog) -> Option<&Path> {
    if log.stable_private_scratch() {
        None
    } else {
        log.private_scratch()
    }
}

fn explicit_stat(question: &Question) -> bool {
    question.act == Act::Stat
        && question.outcome.is_ok()
        && matches!(question.call, "statx" | "stat" | "lstat" | "newfstatat")
}

fn unanswered(question: &Question, path: &Path) -> Refusal {
    Refusal::Unanswered {
        order: question.order,
        call: question.call,
        path: path.to_owned(),
    }
}
