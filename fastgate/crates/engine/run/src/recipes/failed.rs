//! How a block failed, for the work of one grant, which does not try it twice.

use super::record::{Failure, Record};
use super::{Blocks, Moment};
use std::path::PathBuf;

/// Why a target cannot run: a block that it reads the files of failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    pub block: String,
    /// `None` when the log says it.
    pub why: Option<String>,
    pub log: PathBuf,
}

impl Blocks<'_> {
    /// How the block failed in the work of this grant, which does not try it twice.
    pub(super) fn failed(&self, record: Option<&Record>) -> Option<Failure> {
        let record =
            record.filter(|record| record.grant.is_some() && record.grant == self.grant)?;
        record.failed.clone()
    }

    /// The failed block that keeps `target` from running, in the work of this grant.
    pub fn blocked(&self, target: &str, moment: &Moment) -> Option<Blocked> {
        let needed = self.config.recipes.needed([target]);
        needed.into_iter().find_map(|name| {
            if self.ended_well(name) {
                return None;
            }
            let failure = self.failed(self.record(name, moment).as_deref())?;
            Some(Blocked {
                block: name.to_owned(),
                why: failure.why,
                log: failure.log,
            })
        })
    }
}
