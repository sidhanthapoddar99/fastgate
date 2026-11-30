//! The provider owns the generation pin. The cache owns the key and execution checks.

mod lane;
#[cfg(test)]
mod tests;

pub use lane::{CommandRecipe, CommandRecording, CommandResult, LaneSource, PreparedCommand};

use crate::{Cache, Candidate, Context, Input, Key, Lookup, Snapshot, Unkeyable};
use fast_gate_home::CaseKeys;
use fast_gate_observe::{Evidence, Policy, ReadOnlyRoot, RootIdentity, RunIdentity, probe};
use fast_gate_queue::lanes::DirectoryProjection;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::Path,
    time::{Instant, SystemTime},
};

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
#[derive(Clone)]
pub struct ProtectedView {
    pub(crate) root: ReadOnlyRoot,
    pub(crate) stamp: ViewStamp,
    pub(crate) binding: ViewBinding,
    pub(crate) directory_projection: Option<DirectoryProjection>,
    pub(crate) sealed_source: bool,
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
            directory_projection: None,
            sealed_source: false,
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

    fn recheck_before(&self, deadline: Instant) -> Result<(), Unkeyable> {
        let view = self.clone();
        probe::within(deadline, move || view.recheck()).map_err(|_| {
            Unkeyable("the protected view could not be rechecked before the deadline".into())
        })?
    }
}

pub trait ViewPin {
    fn entered(&self) -> &ProtectedView;
    fn recheck_grant(&self, deadline: Instant) -> Result<(), Unkeyable>;
}

pub trait Provider {
    fn pin(&self, run: &RunIdentity) -> Result<Box<dyn ViewPin + '_>, Unkeyable>;
}

/// A lookup and possible certification under the same live provider pin.
pub struct Prepared<'a> {
    pin: Box<dyn ViewPin + 'a>,
    run: &'a RunIdentity,
    recipe: RecipeKey<'a>,
    inputs: BTreeSet<Input>,
    keys: &'a CaseKeys,
    before: Snapshot,
    selector: Key,
    deadline: Instant,
}

struct RecipeKey<'a> {
    context: &'a Context<'a>,
    environment: Option<BTreeMap<OsString, OsString>>,
    invocation: Option<[u8; 32]>,
}

impl<'a> RecipeKey<'a> {
    fn unchanged(context: &'a Context<'a>) -> Self {
        Self {
            context,
            environment: None,
            invocation: None,
        }
    }

    fn context(&self) -> Context<'_> {
        Context {
            environment: self
                .environment
                .as_ref()
                .unwrap_or(self.context.environment),
            ..*self.context
        }
    }
}

enum Reads<'a> {
    Explicit(&'a BTreeSet<Input>),
    Previous(&'a BTreeSet<Input>, &'a Cache),
}

impl Reads<'_> {
    fn resolve(self, selector: &Key, deadline: Instant) -> Result<BTreeSet<Input>, Unkeyable> {
        match self {
            Self::Explicit(paths) => Ok(paths.clone()),
            Self::Previous(required, store) => {
                let mut paths = store
                    .suggested_inputs(selector, deadline)?
                    .ok_or_else(|| Unkeyable("the recipe has no prior input set".into()))?;
                paths.extend(required.iter().cloned());
                Ok(paths)
            }
        }
    }
}

impl<'a> Prepared<'a> {
    pub fn start(
        provider: &'a dyn Provider,
        run: &'a RunIdentity,
        context: &'a Context<'a>,
        inputs: &BTreeSet<Input>,
        keys: &'a CaseKeys,
        now: SystemTime,
    ) -> Result<Self, Unkeyable> {
        Self::prepare(
            provider,
            run,
            RecipeKey::unchanged(context),
            Reads::Explicit(inputs),
            keys,
            (now, probe::deadline(None)),
        )
    }

    fn prepare(
        provider: &'a dyn Provider,
        run: &'a RunIdentity,
        recipe: RecipeKey<'a>,
        reads: Reads<'_>,
        keys: &'a CaseKeys,
        time: (SystemTime, Instant),
    ) -> Result<Self, Unkeyable> {
        let context = recipe.context();
        if run.target != context.unit || run.lane != context.lane {
            return Err(Unkeyable(
                "the prepared key belongs to another unit or lane".into(),
            ));
        }
        let pin = provider.pin(run)?;
        pin.recheck_grant(time.1)?;
        let selector = context.selector(pin.entered(), recipe.invocation.as_ref(), keys);
        let inputs = reads.resolve(&selector, time.1)?;
        let before = Snapshot::take_in(
            pin.entered(),
            &context,
            &inputs,
            keys,
            time,
            recipe.invocation.as_ref(),
        )?;
        Ok(Self {
            pin,
            run,
            recipe,
            inputs,
            keys,
            before,
            selector,
            deadline: time.1,
        })
    }

    pub fn lookup(&self, cache: &Cache, now: SystemTime, reuse: bool) -> Result<Lookup, Unkeyable> {
        if !reuse {
            return Ok(Lookup::Miss("reuse was bypassed by request"));
        }
        self.pin.recheck_grant(self.deadline)?;
        self.pin.entered().recheck_before(self.deadline)?;
        let decision = cache.find_before(self.before.key(), now, self.deadline)?;
        if matches!(decision, Lookup::Hit(_))
            && !self.before.unchanged(&self.again(now, self.deadline)?)
        {
            return Err(Unkeyable(
                "the protected inputs changed before reuse".into(),
            ));
        }
        Ok(decision)
    }

    /// Commit accounting when the caller has decided to skip on this protected result.
    #[cfg(test)]
    fn credit_hit(&self, cache: &Cache, now: SystemTime, reuse: bool) -> Result<Lookup, Unkeyable> {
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
    fn stage(
        &self,
        evidence: &Evidence,
        entered_projection: Option<DirectoryProjection>,
        wall_ms: u64,
        now: SystemTime,
        deadline: Instant,
        passed: bool,
    ) -> Result<Candidate, Unkeyable> {
        let after = self.again(now, deadline)?;
        let inputs = self.observed_inputs(evidence, entered_projection)?;
        let verify_affinity = |snapshot: &Snapshot| {
            if evidence
                .cpu_affinity()
                .is_some_and(|mask| !snapshot.matches_affinity(mask))
            {
                return Err(unbound_affinity());
            }
            Ok(())
        };
        if inputs == self.inputs {
            verify_affinity(&self.before)?;
            return self.stage_for(
                &self.before,
                &after,
                &inputs,
                evidence,
                entered_projection,
                (wall_ms, passed),
            );
        }
        if !self.pin.entered().sealed_source || !self.before.unchanged(&after) {
            return Err(Unkeyable(
                "the observed inputs cannot extend this source snapshot".into(),
            ));
        }
        // The sealed tree proves the same absence before and after the trace. An affinity
        // learned from the trace must additionally match the actual command thread.
        let before = self.capture(&inputs, now, deadline)?;
        verify_affinity(&before)?;
        let after = self.capture(&inputs, now, deadline)?;
        self.stage_for(
            &before,
            &after,
            &inputs,
            evidence,
            entered_projection,
            (wall_ms, passed),
        )
    }

    fn observed_inputs(
        &self,
        evidence: &Evidence,
        projection: Option<DirectoryProjection>,
    ) -> Result<BTreeSet<Input>, Unkeyable> {
        let mut inputs = self.inputs.clone();
        if evidence.cpu_affinity().is_some() {
            inputs.insert(Input::cpu_affinity());
        }
        for observed in evidence
            .inputs()
            .iter()
            .filter(|input| input.presence == fast_gate_observe::Presence::Missing)
        {
            inputs.insert(crate::evidence::observation(observed, projection)?.input);
        }
        Ok(inputs)
    }

    fn stage_for(
        &self,
        before: &Snapshot,
        after: &Snapshot,
        inputs: &BTreeSet<Input>,
        evidence: &Evidence,
        entered_projection: Option<DirectoryProjection>,
        (wall_ms, passed): (u64, bool),
    ) -> Result<Candidate, Unkeyable> {
        Candidate::stage_in(
            before,
            after,
            self.run,
            evidence,
            entered_projection,
            wall_ms,
            passed,
        )
        .map(|candidate| candidate.remember(self.selector.clone(), inputs.clone()))
    }

    fn again(&self, now: SystemTime, deadline: Instant) -> Result<Snapshot, Unkeyable> {
        self.capture(&self.inputs, now, deadline)
    }

    fn capture(
        &self,
        inputs: &BTreeSet<Input>,
        now: SystemTime,
        deadline: Instant,
    ) -> Result<Snapshot, Unkeyable> {
        self.pin.recheck_grant(deadline)?;
        Snapshot::take_in(
            self.pin.entered(),
            &self.recipe.context(),
            inputs,
            self.keys,
            (now, deadline),
            self.recipe.invocation.as_ref(),
        )
    }
}

fn unbound_affinity() -> Unkeyable {
    Unkeyable("the observed CPU affinity could not be bound to the cache lookup".into())
}
