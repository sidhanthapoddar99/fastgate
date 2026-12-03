//! Credits a completed walk only when its answers span the run.

use crate::live::{Ending, Live};

use crate::{Refusal, Seen, Walked, walked::Present};
use fastgate_answer::{Coarse, Kind, LastLink, Lease, Memo, Moment, Stamp};
use fastgate_tree::{Answer, Ask, Digest, Label, LabelId, Lane};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MINUTE_NS: i64 = 60_000_000_000;
const OLD_EXTERNAL: &str = "external file accepted by age";

/// Clocks sampled immediately before starting the unit.
#[derive(Clone, Copy, Debug)]
pub struct RunStart {
    moment: Moment,
    coarse: Coarse,
}

impl RunStart {
    pub fn now() -> Result<Self, fastgate_answer::Refused> {
        // The earlier coarse sample must also predate the launch.
        let coarse = Coarse::now();
        Ok(Self {
            moment: Moment::now()?,
            coarse,
        })
    }
}

/// Evidence in hand before launch. The optional age policy applies only to external files and can
/// yield operational credit.
pub struct RunCredit<'a> {
    pub start: RunStart,
    pub sealed_before: &'a BTreeMap<Label, Stamp>,
    pub allow_old_external: bool,
}

/// A complete walk can either supply answers for a pass or only teach the next attempt its shape.
#[derive(Debug)]
pub enum Credit {
    Credited {
        answers: Vec<Answer>,
        lane: Lane,
        /// When present, the caller must bind this exact directory into its key and only reuse
        /// the record in that checkout, because some reused artifacts lack a causal witness.
        checkout: Option<PathBuf>,
    },
    ShapeOnly {
        uncredited: Vec<Label>,
        /// The scratch paths for which after-run evidence cannot establish what was consumed.
        scratch: Vec<PathBuf>,
    },
}

impl Walked {
    /// Credits this walk. New files are enrolled by a guarded read for a later attempt; enrolling
    /// during this call cannot credit the current run. The start must precede this walk on the
    /// same boot.
    pub fn credit(
        &self,
        proof: RunCredit<'_>,
        memo: &mut Memo,
        lease: &dyn Lease,
    ) -> Result<Credit, Refusal> {
        if !proof.start.moment.is_before(self.walk_entry()) {
            return Err(Refusal::InvalidRunStart);
        }
        let mut state = Check {
            walk: self,
            proof,
            memo,
            lease,
            live: Live::new()?,
            lane: self.lane().clone(),
        };
        let mut answers = Vec::new();
        let mut uncredited = Vec::new();
        for id in self.shape().labels() {
            let label = self.shape().label(id);
            match state.answer(id, &label)? {
                Some(answer) => answers.push(answer),
                None => uncredited.push(label),
            }
        }
        if !uncredited.is_empty() || !self.uncredited_scratch().is_empty() {
            return Ok(Credit::ShapeOnly {
                uncredited,
                scratch: self.uncredited_scratch().to_vec(),
            });
        }
        Ok(Credit::Credited {
            answers,
            lane: state.lane,
            checkout: self.checkout_bound().then(|| self.checkout().to_owned()),
        })
    }
}

struct Check<'a> {
    walk: &'a Walked,
    proof: RunCredit<'a>,
    memo: &'a mut Memo,
    lease: &'a dyn Lease,
    live: Live,
    lane: Lane,
}

impl Check<'_> {
    fn answer(&mut self, id: LabelId, label: &Label) -> Result<Option<Answer>, Refusal> {
        let unobserved = || Refusal::Unobserved {
            label: label.to_string(),
        };
        let path = self.walk.path(label).ok_or_else(unobserved)?;
        let ask = self.walk.shape().ask(id);
        let present = match self.walk.seen_at(id).ok_or_else(unobserved)? {
            Seen::Present(present) => present,
            // A post-retirement re-read supplies the shape and answer but cannot prove that
            // a mutable kernel setting held those bytes while the unit ran.
            Seen::HostPseudo(_) => return Ok(None),
            missing => return self.missing(&path, missing),
        };
        let stamp = present.stamp();
        let permission_probe = ask.accesses().next().is_some();
        if permission_probe && (!self.settled(label, stamp) || !self.access(&path, ask, present)?) {
            return Ok(None);
        }
        let content_asked = ask.intersects(Ask::STAT | Ask::READ | Ask::EXEC);
        let content = if stamp.kind() == Kind::File && content_asked {
            let Some(content) = self.file(&path, label, stamp, ask)? else {
                return Ok(None);
            };
            Some(content)
        } else if self.settled(label, stamp) {
            None
        } else {
            return Ok(None);
        };
        Ok(Some(crate::walked::answer::present(present, ask, content)))
    }

    fn access(&mut self, path: &Path, ask: Ask, present: &Present) -> Result<bool, Refusal> {
        let trail = self.live.resolve(path, LastLink::Stop)?;
        let Ending::Found { spot, stamp } = trail.end else {
            return Ok(false);
        };
        Ok(spot.path == path
            && &stamp == present.stamp()
            && &self.live.access(&spot, &stamp, ask)? == present.access())
    }

    fn missing(&self, path: &Path, seen: &Seen) -> Result<Option<Answer>, Refusal> {
        let proved_parent = path
            .parent()
            .and_then(|path| self.walk.observation(path))
            .is_some_and(|(label, seen)| match seen {
                Seen::Present(parent) if parent.stamp().kind() == Kind::Directory => {
                    self.settled(&label, parent.stamp())
                }
                _ => false,
            });
        if !proved_parent {
            return Ok(None);
        }
        match seen {
            Seen::Absent => Ok(Some(Answer::Absent)),
            Seen::Denied(errno) => Ok(Some(Answer::denied(*errno)?)),
            Seen::Present(_) | Seen::HostPseudo(_) => Ok(None),
        }
    }

    fn settled(&self, label: &Label, stamp: &Stamp) -> bool {
        stamp.settled(self.proof.start.coarse) || self.proof.sealed_before.get(label) == Some(stamp)
    }

    fn file(
        &mut self,
        path: &Path,
        label: &Label,
        stamp: &Stamp,
        ask: Ask,
    ) -> Result<Option<Digest>, Refusal> {
        if let Some(entry) = self
            .memo
            .made_before(stamp, &self.proof.start.moment)
            .copied()
        {
            self.lease_reason(entry.lease())?;
            return Ok(Some(Digest(*entry.digest())));
        }
        let Some(latest) = self.enrol_file(path, stamp, ask)? else {
            return Ok(None);
        };
        if !matches!(label.root(), fastgate_tree::Root::Artifact(_))
            && self.old_external(path, stamp)
        {
            self.lane = self.lane.clone().weaken(OLD_EXTERNAL)?;
            self.lease_reason(latest.lease())?;
            return Ok(Some(Digest(*latest.digest())));
        }
        Ok(None)
    }

    fn enrol_file(
        &mut self,
        path: &Path,
        expected: &Stamp,
        ask: Ask,
    ) -> Result<Option<fastgate_answer::GuardedRead>, Refusal> {
        let trail = self.live.resolve(path, LastLink::Stop)?;
        let Ending::Found { spot, stamp } = trail.end else {
            return Ok(None);
        };
        if spot.path != path || stamp != *expected {
            return Ok(None);
        }
        match self.live.read(&spot, ask.contains(Ask::EXEC), self.lease) {
            Ok(read) if read.stamp() == expected => {
                if self.memo.record(&read).is_ok() {
                    Ok(Some(read))
                } else {
                    Ok(None)
                }
            }
            Ok(_) | Err(Refusal::NoAnswer { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn old_external(&self, path: &Path, stamp: &Stamp) -> bool {
        self.proof.allow_old_external
            && !path.starts_with(self.walk.checkout())
            && self
                .proof
                .start
                .coarse
                .nanos()
                .checked_sub(MINUTE_NS)
                .is_some_and(|edge| stamp.changed().max(stamp.modified()) < edge)
    }

    fn lease_reason(&mut self, proof: fastgate_answer::LeaseProof) -> Result<(), Refusal> {
        if let Some(reason) = proof.operational_reason() {
            self.lane = self.lane.clone().weaken(reason)?;
        }
        Ok(())
    }
}
