//! The provider owns the generation pin. The cache owns the key and execution checks.

mod lane;

pub use lane::LaneSource;

use crate::{Cache, Candidate, Context, Input, Lookup, Snapshot, Unkeyable};
use fast_gate_home::CaseKeys;
use fast_gate_observe::{Evidence, Policy, ReadOnlyRoot, RootIdentity, RunIdentity};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, path::Path, time::SystemTime};

/// Reusable view identity. Physical handles belong to the execution binding only.
#[derive(Clone)]
pub struct ViewStamp {
    pub manifest: [u8; 32],
    pub policy: [u8; 32],
    pub logical_root: String,
}

/// The grant that the launcher and supervisor must agree on for this execution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewBinding {
    pub provider: [u8; 32],
    pub lane: String,
    pub generation: u64,
    pub root: RootIdentity,
}

/// The read-only view entered for the payload. Its provider keeps the underlying generation
/// immutable, including against writes through other mounts or names.
pub struct ProtectedView {
    pub(crate) root: ReadOnlyRoot,
    pub(crate) stamp: ViewStamp,
    pub(crate) binding: ViewBinding,
}

impl ProtectedView {
    pub fn entered(
        root: &Path,
        stamp: ViewStamp,
        provider: [u8; 32],
        lane: String,
        generation: u64,
    ) -> Result<Self, Unkeyable> {
        let root = ReadOnlyRoot::open(root)
            .map_err(|_| Unkeyable("the provider did not enter a read-only view".into()))?;
        let binding = ViewBinding {
            provider,
            lane,
            generation,
            root: root.identity(),
        };
        Ok(Self {
            root,
            stamp,
            binding,
        })
    }

    pub fn observation_policy(&self) -> Policy {
        Policy::protected(self.root.clone())
    }

    pub fn observation_projection(&self, logical_root: &Path) -> Policy {
        Policy::projected(self.root.clone(), logical_root.to_owned())
    }

    pub fn binding(&self) -> &ViewBinding {
        &self.binding
    }

    pub fn recheck(&self) -> Result<(), Unkeyable> {
        self.root
            .recheck()
            .map_err(|_| Unkeyable("the entered read-only view changed".into()))
    }
}

pub trait ViewPin {
    fn entered(&self) -> &ProtectedView;
    fn recheck_grant(&self) -> Result<(), Unkeyable>;
}

pub trait Provider {
    fn pin(&self, run: &RunIdentity) -> Result<Box<dyn ViewPin + '_>, Unkeyable>;
}

/// A lookup and possible certification under the same live provider pin.
pub struct Prepared<'a> {
    pin: Box<dyn ViewPin + 'a>,
    run: &'a RunIdentity,
    context: &'a Context<'a>,
    inputs: &'a BTreeSet<Input>,
    keys: &'a CaseKeys,
    before: Snapshot,
}

impl<'a> Prepared<'a> {
    pub fn start(
        provider: &'a dyn Provider,
        run: &'a RunIdentity,
        context: &'a Context<'a>,
        inputs: &'a BTreeSet<Input>,
        keys: &'a CaseKeys,
        now: SystemTime,
    ) -> Result<Self, Unkeyable> {
        if run.target != context.unit || run.lane != context.lane {
            return Err(Unkeyable(
                "the prepared key belongs to another unit or lane".into(),
            ));
        }
        let pin = provider.pin(run)?;
        pin.recheck_grant()?;
        let before = Snapshot::take_in(pin.entered(), context, inputs, keys, now)?;
        Ok(Self {
            pin,
            run,
            context,
            inputs,
            keys,
            before,
        })
    }

    pub fn lookup(&self, cache: &Cache, now: SystemTime, reuse: bool) -> Result<Lookup, Unkeyable> {
        if !reuse {
            return Ok(Lookup::Miss("reuse was bypassed by request"));
        }
        self.pin.recheck_grant()?;
        self.pin.entered().recheck()?;
        let decision = cache.find(self.before.key(), now);
        if matches!(decision, Lookup::Hit(_)) && !self.before.unchanged(&self.again(now)?) {
            return Err(Unkeyable(
                "the protected inputs changed before reuse".into(),
            ));
        }
        Ok(decision)
    }

    /// Commit accounting when the caller has decided to skip on this protected result.
    pub fn credit_hit(
        &self,
        cache: &Cache,
        now: SystemTime,
        reuse: bool,
    ) -> Result<Lookup, Unkeyable> {
        let decision = self.lookup(cache, now, reuse)?;
        if let Lookup::Hit(pass) = &decision {
            cache.record_hit(self.run, pass)?;
        }
        Ok(decision)
    }

    pub fn view(&self) -> &ProtectedView {
        self.pin.entered()
    }

    pub fn pin(&self) -> &dyn ViewPin {
        &*self.pin
    }

    /// A real runner decides the complete verdict after draining this execution.
    pub fn stage(
        &self,
        complete_pass: bool,
        evidence: Option<&Evidence>,
        wall_ms: u64,
        now: SystemTime,
    ) -> Result<Candidate, Unkeyable> {
        if !complete_pass {
            return Err(Unkeyable("the unit did not pass in full".into()));
        }
        let recording =
            evidence.ok_or_else(|| Unkeyable("the live recording is missing".into()))?;
        let after = self.again(now)?;
        Candidate::stage_in(&self.before, &after, self.run, recording, wall_ms)
    }

    fn again(&self, now: SystemTime) -> Result<Snapshot, Unkeyable> {
        self.pin.recheck_grant()?;
        Snapshot::take_in(
            self.pin.entered(),
            self.context,
            self.inputs,
            self.keys,
            now,
        )
    }
}
