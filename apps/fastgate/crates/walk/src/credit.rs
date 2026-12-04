//! Credits a completed walk only when its answers span the run.

use crate::live::{Ending, Live};

use crate::{HostBefore, Refusal, Seen, Walked, walked::Present};
use fastgate_answer::{
    Coarse, DirectoryAnchor, HostPseudo, Kind, LastLink, Lease, LeaseAncestor, LeaseProof, Memo,
    Moment, Refused, SharedTemp, Stamp, host_pseudo, shared_temp_path,
};
use fastgate_tree::{Answer, Ask, Digest, Label, LabelId, Lane, Root};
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

    /// A complete stamp that was settled before this attempt, for a validated imported input.
    pub fn settled_before(&self, stamp: &Stamp) -> bool {
        stamp.settled(self.coarse)
    }
}

/// Evidence in hand before launch. The optional age policy applies only to external files and can
/// yield operational credit.
pub struct RunCredit<'a> {
    pub start: RunStart,
    pub sealed_before: &'a BTreeMap<Label, Stamp>,
    pub host_before: Option<&'a HostBefore>,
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
            Seen::HostPseudo(value) => return self.host(&path, label, ask, *value),
            missing => return self.missing(&path, label, missing),
        };
        let stamp = present.stamp();
        if ask.stable_directory_only() {
            return self.stable_directory(&path, label, ask, present);
        }
        let mount_questions = Ask::EXISTS | Ask::ENTER | Ask::FILESYSTEM_KIND;
        if self.walk.is_cold_cargo_mount(label)
            && ask.contains(Ask::FILESYSTEM_KIND)
            && mount_questions.contains(ask)
        {
            // The fresh launch pinned this parent around output-root creation. Adding that
            // root changes its ctime, but the walk already matched its exact identity and mount.
            return if self.filesystem_kind(&path, present)? {
                Ok(Some(crate::walked::answer::present(present, ask, None)))
            } else {
                Ok(None)
            };
        }
        let anchor = if ask.contains(Ask::DIRECTORY_ANCHOR) {
            let Some(anchor) =
                self.directory_anchor(&path, label, stamp, ask.contains(Ask::ENTER))?
            else {
                return Ok(None);
            };
            Some(anchor)
        } else {
            None
        };
        if ask.is_lease_ancestor_stat() {
            return self.lease_ancestor(&path, label, *stamp);
        }
        if ask == Ask::ENTER && label.root() == &Root::Host && shared_temp_path(&path) {
            return self.shared_temp(&path, label, present);
        }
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
        } else if ask.is_directory_anchor() || self.settled(label, stamp) {
            None
        } else {
            return Ok(None);
        };
        if ask.contains(Ask::FILESYSTEM_KIND) && !self.filesystem_kind(&path, present)? {
            return Ok(None);
        }
        let mut answer = crate::walked::answer::present(present, ask, content);
        if let Answer::Present(object) = &mut answer {
            object.anchor = anchor.map(|anchor| anchor.identity);
        }
        Ok(Some(answer))
    }

    fn directory_anchor(
        &mut self,
        path: &Path,
        label: &Label,
        walked: &Stamp,
        search: bool,
    ) -> Result<Option<DirectoryAnchor>, Refusal> {
        let Some(before) = self
            .proof
            .host_before
            .and_then(|host| host.directory_anchor(label, search))
        else {
            return Ok(None);
        };
        if DirectoryAnchor::read(path, Some(walked), search) != Ok(before) {
            return Ok(None);
        }
        self.lease_reason(LeaseProof::Unavailable)?;
        Ok(Some(before))
    }

    fn lease_ancestor(
        &mut self,
        path: &Path,
        label: &Label,
        walked: Stamp,
    ) -> Result<Option<Answer>, Refusal> {
        let Some(before) = self
            .proof
            .host_before
            .and_then(|host| host.lease_ancestor(label))
        else {
            return Ok(None);
        };
        if LeaseAncestor::read(path, Some(walked)) != Ok(before) {
            return Ok(None);
        }
        self.lease_reason(LeaseProof::Unavailable)?;
        Ok(Some(before.answer()))
    }

    fn stable_directory(
        &mut self,
        path: &Path,
        label: &Label,
        ask: Ask,
        present: &Present,
    ) -> Result<Option<Answer>, Refusal> {
        let Some(before) = self
            .proof
            .host_before
            .and_then(|sample| sample.directory(label))
        else {
            return Ok(None);
        };
        let Some(current) = self.live.pinned_directory(path)? else {
            return Ok(None);
        };
        if !before.same_stable_directory(&current)
            || !present.stamp().same_stable_directory(&current)
        {
            return Ok(None);
        }
        self.lease_reason(LeaseProof::Unavailable)?;
        Ok(Some(crate::walked::answer::present(present, ask, None)))
    }

    fn filesystem_kind(&mut self, path: &Path, present: &Present) -> Result<bool, Refusal> {
        let Some(recorded) = present.filesystem_kind() else {
            return Ok(false);
        };
        let trail = self.live.resolve(path, LastLink::Stop)?;
        let Ending::Found { spot, stamp } = trail.end else {
            return Ok(false);
        };
        if spot.path != path
            || &stamp != present.stamp()
            || self.live.filesystem_kind(&spot, &stamp)? != recorded
        {
            return Ok(false);
        }
        self.lease_reason(LeaseProof::Unavailable)?;
        Ok(true)
    }

    fn shared_temp(
        &mut self,
        path: &Path,
        label: &Label,
        present: &Present,
    ) -> Result<Option<Answer>, Refusal> {
        let Some(before) = self.proof.host_before.and_then(|host| host.temp(label)) else {
            return Ok(None);
        };
        if SharedTemp::read(path, Some(*present.stamp())) != Ok(before) {
            return Ok(None);
        }
        self.lease_reason(LeaseProof::Unavailable)?;
        Ok(Some(crate::walked::answer::present(
            present,
            Ask::ENTER,
            None,
        )))
    }

    fn host(
        &mut self,
        path: &Path,
        label: &Label,
        ask: Ask,
        walked: HostPseudo,
    ) -> Result<Option<Answer>, Refusal> {
        let before = self
            .proof
            .host_before
            .and_then(|host| host.value(label, ask));
        if !unchanged_host(before, walked, || host_pseudo(path, ask)) {
            return Ok(None);
        }
        // Kernel settings have no lease spanning the run. Matching observations do not
        // rule out a transient change that reverted between observations.
        self.lease_reason(LeaseProof::Unavailable)?;
        walked
            .answer(ask)
            .map(Some)
            .map_err(|why| Refusal::NoAnswer {
                path: path.to_owned(),
                why,
            })
    }

    fn access(&mut self, path: &Path, ask: Ask, present: &Present) -> Result<bool, Refusal> {
        let trail = self.live.resolve(path, LastLink::Stop)?;
        if ask.contains(Ask::CONTROLLING_TERMINAL_DEVICE)
            && crate::questions::terminal::device(&self.live, path, &trail)?.is_none()
        {
            return Ok(false);
        }
        let Ending::Found { spot, stamp } = trail.end else {
            return Ok(false);
        };
        Ok(spot.path == path
            && &stamp == present.stamp()
            && &self.live.access(&spot, &stamp, ask)? == present.access())
    }

    fn missing(
        &mut self,
        path: &Path,
        label: &Label,
        seen: &Seen,
    ) -> Result<Option<Answer>, Refusal> {
        if matches!(seen, Seen::Absent) && self.walk.is_proved_cargo_absence(label) {
            let trail = self.live.resolve(path, LastLink::Stop)?;
            let absent = matches!(&trail.end, Ending::Missing { spot, errno }
                if spot.path == path && *errno == rustix::io::Errno::NOENT)
                && !trail
                    .steps
                    .iter()
                    .any(|step| matches!(step, crate::live::Step::Link { .. }));
            return Ok(absent.then_some(Answer::Absent));
        }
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
        if self.walk.is_proved_cargo_artifact(label) {
            self.lease_reason(latest.lease())?;
            return Ok(Some(Digest(*latest.digest())));
        }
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

fn unchanged_host(
    before: Option<HostPseudo>,
    walked: HostPseudo,
    reread: impl FnOnce() -> Result<HostPseudo, Refused>,
) -> bool {
    before == Some(walked) && reread().is_ok_and(|current| current == walked)
}

#[cfg(test)]
mod shared_temp_tests;
#[cfg(test)]
mod stable_directory_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_tree::Meta;
    use rustix::io::Errno;

    fn setting(bytes: &[u8]) -> HostPseudo {
        HostPseudo::Present {
            kind: fastgate_tree::Kind::Regular,
            meta: Meta {
                mode: 0o644,
                uid: 0,
                gid: 0,
            },
            digest: Some(Digest::of(bytes)),
        }
    }

    #[test]
    fn a_host_value_must_match_the_prelaunch_sample_and_the_retired_reread() {
        let first = setting(b"first\n");
        let changed = setting(b"changed\n");
        assert!(unchanged_host(Some(first), first, || Ok(first)));
        assert!(!unchanged_host(None, first, || Ok(first)));
        assert!(!unchanged_host(Some(first), changed, || Ok(changed)));
        assert!(!unchanged_host(Some(first), first, || Ok(changed)));
        assert!(!unchanged_host(Some(first), first, || Err(Refused::Errno(
            Errno::ACCESS
        ))));
    }

    #[test]
    fn a_negative_host_lookup_must_keep_the_same_errno() {
        let absent = HostPseudo::Missing(Errno::NOENT);
        let changed = HostPseudo::Missing(Errno::NOTDIR);
        let present = setting(b"present\n");
        assert!(unchanged_host(Some(absent), absent, || Ok(absent)));
        assert!(!unchanged_host(Some(absent), absent, || Ok(changed)));
        assert!(!unchanged_host(Some(absent), absent, || Ok(present)));
        assert!(!unchanged_host(Some(present), present, || Ok(absent)));
    }
}
