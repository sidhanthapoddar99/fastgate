//! The live worker hands closed question logs to its coordinator over a private descriptor.

use super::{Act, Base, Follow, Kernel, Outcome, Question};
use serde::{Deserialize, Deserializer, de::Error};
use std::path::PathBuf;

pub(crate) mod path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedQuestion {
    order: u64,
    pid: u32,
    call: String,
    act: Act,
    base: Base,
    #[serde(with = "path")]
    path: PathBuf,
    follow: Follow,
    flags: String,
    outcome: Outcome,
    kernel: Option<Kernel>,
}

impl<'de> Deserialize<'de> for Question {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let raw = RecordedQuestion::deserialize(input)?;
        let call = super::table::PATH_CALLS
            .iter()
            .map(|(name, _)| *name)
            .chain(["bind", "ioctl", "fcntl", "fcntl64"])
            .find(|name| *name == raw.call)
            .ok_or_else(|| D::Error::custom("the worker sent an unknown question call"))?;
        Ok(Self {
            order: raw.order,
            pid: raw.pid,
            call,
            act: raw.act,
            base: raw.base,
            path: raw.path,
            follow: raw.follow,
            flags: raw.flags,
            outcome: raw.outcome,
            kernel: raw.kernel,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unprojected_advisory_lock_survives_the_decoder_wire() {
        for call in ["fcntl", "fcntl64"] {
            let question = Question {
                order: 12,
                pid: 23,
                call,
                act: Act::Change,
                base: Base::Descriptor("/repo/fixture".into()),
                path: PathBuf::new(),
                follow: Follow::Follow,
                flags: "F_SETLK".into(),
                outcome: Outcome::Ok,
                kernel: None,
            };
            let encoded = serde_json::to_vec(&question).unwrap();
            assert_eq!(
                serde_json::from_slice::<Question>(&encoded).unwrap(),
                question
            );
        }
    }
}
