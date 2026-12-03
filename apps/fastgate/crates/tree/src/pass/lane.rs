//! The lane a pass stands in, which every report shows.

use crate::frame::{Frame, Reader, check_text, in_order};
use crate::{Error, Projection, Result};
use std::fmt;

const MAX_REASON: usize = 256;
const MAX_REASONS: usize = 16;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Lane {
    /// Every proof holds, and the unit's adapter certifies that its verdict does not depend on the
    /// checkout's path, inode numbers, times or listing order, so portable answers are bound and
    /// the pass is shared across worktrees.
    StrictCertified,
    /// Every proof holds and every field the run could observe is bound, so in practice the pass
    /// hits only in the checkout that made it.
    StrictRaw,
    /// Portable answers, with each proof that was relaxed named by a reason Sid accepted.
    Operational(Reasons),
}

/// One or more reasons, each named once, in order.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Reasons(Vec<String>);

impl Reasons {
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

impl Lane {
    pub fn operational(reason: &str) -> Result<Self> {
        check_text(reason, MAX_REASON, "lane reason")?;
        Ok(Self::Operational(Reasons(vec![reason.to_owned()])))
    }

    /// The lane once `reason` relaxes a proof: operational, with the reason added. A pass that was
    /// to be raw is then folded again under the portable projection, which [`Lane::projection`]
    /// names.
    pub fn weaken(self, reason: &str) -> Result<Self> {
        check_text(reason, MAX_REASON, "lane reason")?;
        let mut reasons = match self {
            Self::Operational(Reasons(reasons)) => reasons,
            Self::StrictCertified | Self::StrictRaw => Vec::new(),
        };
        if let Err(at) = reasons.binary_search_by(|held| held.as_str().cmp(reason)) {
            reasons.insert(at, reason.to_owned());
        }
        if reasons.len() > MAX_REASONS {
            return Err(Error::BadText("lane reasons"));
        }
        Ok(Self::Operational(Reasons(reasons)))
    }

    pub fn is_strict(&self) -> bool {
        !matches!(self, Self::Operational(_))
    }

    /// The projection X is folded under for a pass in this lane.
    pub fn projection(&self) -> Projection {
        match self {
            Self::StrictRaw => Projection::Raw,
            Self::StrictCertified | Self::Operational(_) => Projection::Portable,
        }
    }

    pub(crate) fn encode(&self, w: &mut Frame<Vec<u8>>) {
        match self {
            Self::StrictCertified => {
                w.field(b"strict-certified");
            }
            Self::StrictRaw => {
                w.field(b"strict-raw");
            }
            Self::Operational(reasons) => {
                w.field(b"operational").count(reasons.0.len());
                for reason in &reasons.0 {
                    w.field(reason.as_bytes());
                }
            }
        }
    }

    pub(crate) fn decode(r: &mut Reader) -> Result<Self> {
        match r.field()? {
            b"strict-certified" => Ok(Self::StrictCertified),
            b"strict-raw" => Ok(Self::StrictRaw),
            b"operational" => {
                let count = r.count(9)?;
                if !(1..=MAX_REASONS).contains(&count) {
                    return Err(Error::BadField("lane reasons"));
                }
                let mut reasons: Vec<String> = Vec::with_capacity(count);
                for _ in 0..count {
                    let reason = r.text(MAX_REASON, "lane reason")?;
                    if let Some(last) = reasons.last() {
                        in_order(last, &reason, "lane reasons")?;
                    }
                    reasons.push(reason);
                }
                Ok(Self::Operational(Reasons(reasons)))
            }
            _ => Err(Error::UnknownTag),
        }
    }
}

impl fmt::Display for Lane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StrictCertified => f.write_str("strict, certified"),
            Self::StrictRaw => f.write_str("strict, raw"),
            Self::Operational(reasons) => {
                let reasons: Vec<_> = reasons.iter().collect();
                write!(f, "operational: {}", reasons.join("; "))
            }
        }
    }
}
