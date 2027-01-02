//! What the last look at a block came to, in short. The same project gives the same answer, so a
//! look that finds everything here as it was needs neither the record nor the list of its files.

use super::Blocks;
use super::evidence::{Evidence, Stamps};
use super::moment::Moment;
use super::record::{Files, Record};
use fastgate_cache::input::{InputKind, InputStamp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// It is empty from the start of a run to its good end, and after a bad one.
#[derive(Default, Serialize, Deserialize)]
struct Looked {
    /// The grant under which the block ran or was found kept.
    grant: Option<String>,
    /// `None` when nothing can say later that the block still stands.
    rests: Option<Rests>,
}

/// All that a good end rests on.
#[derive(Serialize, Deserialize)]
struct Rests {
    /// The digest of what the config says of the block.
    own: String,
    /// The state of the files of the block and of each one that it waits for.
    made: BTreeMap<String, String>,
    /// The digest of every file that Git lists.
    whole: String,
    /// What Git says beside them, for a script that asks it, and whether the branch counts.
    git: Option<(bool, String)>,
    /// The programs that its scripts call.
    calls: BTreeSet<String>,
    /// The programs, and each file that Git does not list.
    beside: Vec<InputStamp>,
}

impl Blocks<'_> {
    fn looked(&self, name: &str) -> Looked {
        self.store.get(&selector(name)).unwrap_or_default()
    }

    /// Whether the block is known to have ended well when it last ran.
    pub(super) fn ended_well(&self, name: &str) -> bool {
        let looked = self.looked(name);
        looked.grant.is_some() || looked.rests.is_some()
    }

    /// Says that nothing of the block stands from now on.
    pub(super) fn forget(&self, name: &str) {
        let _ = self.store.keep(&selector(name), &Looked::default());
    }

    /// Writes down the look that found the block kept, or the one after its good end. Without it,
    /// the next look goes through the record.
    pub(super) fn remember(&self, name: &str, found: Option<(&Evidence, &Moment)>) {
        let looked = Looked {
            grant: self.grant.clone(),
            rests: found.and_then(|(evidence, moment)| self.rests(name, evidence, moment)),
        };
        let _ = self.store.keep(&selector(name), &looked);
    }

    fn rests(&self, name: &str, evidence: &Evidence, moment: &Moment) -> Option<Rests> {
        let block = self.block(name);
        let made = block.after.iter().map(String::as_str).chain([name]);
        let made = made.map(|name| {
            Some((
                name.to_owned(),
                self.seen(name, moment).ok()?.whole.clone()?,
            ))
        });
        let code = evidence.code.as_ref()?;
        let listed = |stamp: &&InputStamp| moment.lists(self.loaded, stamp.key());
        let beside = evidence.inputs.iter().filter(|stamp| !listed(stamp));
        Some(Rests {
            own: self.own_settings(block).ok()?,
            made: made.collect::<Option<_>>()?,
            whole: moment.whole(self.loaded).ok()?,
            git: code.git().map(|(branch, said)| (branch, said.to_owned())),
            calls: code.calls.clone(),
            beside: beside.cloned().collect(),
        })
    }

    /// Whether another part of this grant's work already ran or checked the block.
    fn settled(&self, looked: &Looked) -> bool {
        self.grant.is_some() && looked.grant == self.grant
    }

    /// Whether the last look says enough, so that nobody needs the block's record. A `fresh` run
    /// takes the word of its own grant alone.
    pub(super) fn is_kept(&self, name: &str, (fresh, moment): (bool, &Moment)) -> bool {
        let looked = self.looked(name);
        if self.settled(&looked) {
            return true;
        }
        let kept = !fresh && self.stands(name, &looked, moment);
        if kept && self.grant.is_some() {
            let grant = self.grant.clone();
            let _ = self
                .store
                .keep(&selector(name), &Looked { grant, ..looked });
        }
        kept
    }

    /// Whether the block still stands, because all that its last good look rested on is as it was.
    /// Anything that cannot be told now has the block looked at in full.
    fn stands(&self, name: &str, looked: &Looked, moment: &Moment) -> bool {
        let Some(rests) = &looked.rests else {
            return false;
        };
        let made = |(name, was): (&String, &String)| {
            let seen = self.seen(name, moment);
            seen.is_ok_and(|seen| seen.whole.as_ref() == Some(was))
        };
        let git = |(branch, was): &(bool, String)| {
            let said = moment.git(self.loaded, *branch);
            said.is_ok_and(|said| said == *was)
        };
        self.own_settings(self.block(name)).as_ref() == Ok(&rests.own)
            && rests.made.iter().all(made)
            && moment.whole(self.loaded).as_ref() == Ok(&rests.whole)
            && rests.git.as_ref().is_none_or(git)
            && self
                .beside_now(name, rests, moment)
                .is_ok_and(|now| now.eq(&rests.beside))
    }

    /// The stamps of what Git does not list, as they are now: the programs that its commands and
    /// its scripts lead to, the files that the block names, and those that its code led to.
    fn beside_now(
        &self,
        name: &str,
        rests: &Rests,
        moment: &Moment,
    ) -> Result<Vec<InputStamp>, String> {
        let block = self.block(name);
        let filled = self.filled(block)?;
        let mut stamps = Stamps::new(self.loaded, &rests.beside, moment);
        stamps.take_all(
            self.programs((block, &filled), moment)?,
            InputKind::Executable,
        )?;
        let called = self.called((block, &filled), &rests.calls, moment);
        stamps.take_all(called, InputKind::Executable)?;
        let files = rests.beside.iter().map(InputStamp::key);
        let files = files.filter(|(_, kind)| *kind == InputKind::Content);
        let files = files.map(|(path, _)| self.root.join(path));
        stamps.take_all(files, InputKind::Content)?;
        let names = moment.names(self.loaded)?;
        let unlisted = self.unlisted(block, &self.said(block, &filled), names)?;
        let unlisted = unlisted.iter().map(|path| self.root.join(path));
        stamps.take_all(unlisted, InputKind::Content)?;
        Ok(stamps.into_all())
    }

    /// Writes down that a look in full found the block kept, and in its record what spares the next
    /// one a read.
    pub(super) fn settle(
        &self,
        name: &str,
        evidence: &Evidence,
        made: Files,
        (record, moment): (&Record, &Moment),
    ) {
        let changed = made.seen != record.made.seen
            || made.seen.is_none() && made.stable != record.made.stable;
        if evidence.news || changed {
            let record = Record {
                key: Some(evidence.key.clone()),
                settings: evidence.settings.clone(),
                inputs: evidence.inputs.clone(),
                code: evidence.code.clone(),
                made,
                threads: record.threads,
                folder: record.folder.clone(),
                grant: self.grant.clone(),
                last_diff: record.last_diff.clone(),
                ..Record::default()
            };
            let _ = self.keep(name, record, moment);
        }
        self.remember(name, Some((evidence, moment)));
    }
}

fn selector(name: &str) -> String {
    format!("recipe looked v1 {name}")
}
