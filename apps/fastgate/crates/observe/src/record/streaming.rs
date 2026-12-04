//! The producer's launch sample is checked by the same code in either decoder.

use crate::{Act, QuestionLog, Unkeyable, trace};
use fastgate_process::process::capture::RecordedLaunchFacts;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StreamingProof {
    helper: u32,
    #[serde(with = "trace::wire_path")]
    program: PathBuf,
    #[serde(with = "trace::wire_path")]
    cgroup: PathBuf,
    sampled: [u8; 32],
    expected: [u8; 32],
    identity: (u32, u32),
    no_controlling_terminal: bool,
}

impl StreamingProof {
    pub(super) fn capture(
        facts: &RecordedLaunchFacts,
        expected: [u8; 32],
    ) -> Result<Self, Unkeyable> {
        Ok(Self {
            helper: facts.helper_pid(),
            program: facts
                .exact_streaming_payload()
                .ok_or_else(refuse)?
                .to_owned(),
            cgroup: facts.cgroup().to_owned(),
            sampled: facts.digest(),
            expected,
            identity: facts.identity(),
            no_controlling_terminal: facts.no_controlling_terminal(),
        })
    }

    pub(super) fn finish(
        self,
        parsed: trace::Parsed,
        exit: Option<i32>,
    ) -> Result<QuestionLog, Unkeyable> {
        let mut log =
            parsed.into_questions_with_cargo_launch(exit, Some((self.helper, &self.program)))?;
        self.verify_exec(&log)?;
        log.verify_access_context(Some(self.identity))?;
        // The trace supplies the held helper's timer slack to complete its sampled digest.
        log.bind_recorded_launch(&self.cgroup, self.sampled, Some(self.helper));
        if log.recorded_launches() != Some([self.expected].as_slice()) {
            return Err(Unkeyable::UnsupportedOperation(
                "the measured streaming Cargo launch differs from its recipe".into(),
            ));
        }
        Ok(log.with_no_controlling_terminal(self.no_controlling_terminal))
    }

    fn verify_exec(&self, log: &QuestionLog) -> Result<(), Unkeyable> {
        let mut execs = log.questions().iter().filter(|question| {
            question.pid == self.helper && question.act == Act::Exec && question.outcome.is_ok()
        });
        for _ in 0..2 {
            let exec = execs.next().ok_or_else(refuse)?;
            if exec.base.directory().join(&exec.path) != self.program {
                return Err(refuse());
            }
        }
        execs.next().is_none().then_some(()).ok_or_else(refuse)
    }
}

fn refuse() -> Unkeyable {
    Unkeyable::UnsupportedOperation(
        "the streaming helper did not exec its measured Cargo producer".into(),
    )
}
