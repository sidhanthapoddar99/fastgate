//! The live worker hands closed question logs to its coordinator over a private descriptor.

use super::{Act, Base, Follow, Kernel, Outcome, Question};
use serde::{Deserialize, Deserializer, de::Error};
use std::path::PathBuf;

pub(super) mod path;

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
            .chain(["bind", "ioctl"])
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
