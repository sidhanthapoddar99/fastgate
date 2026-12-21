//! What the build of each unit read, for a tool that is a build. The unit's pass rests on it beside
//! its key.

use fastgate_reuse::compiled::CompiledInputs;
use fastgate_workspace::check::Unit;
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

/// The reads of the units that ran, by name. The command that keeps the passes asks for them.
#[derive(Default)]
pub struct BuildReads(Mutex<BTreeMap<String, CompiledInputs>>);

impl BuildReads {
    pub fn keep(&self, unit: &Unit, read: CompiledInputs) {
        self.held().insert(unit.name.clone(), read);
    }

    pub fn of(&self, unit: &str) -> Option<CompiledInputs> {
        self.held().get(unit).cloned()
    }

    fn held(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, CompiledInputs>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
