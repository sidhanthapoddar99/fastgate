//! What each program of a target gets for its own, and the target's variables that name some of it.

use super::TargetDef;
use crate::config::keys::recipe::Requested;
use crate::config::keys::words::expand;
use std::collections::BTreeMap;

/// The values that no two programs of a target share.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requests {
    /// What is asked for, by the variable that gets it.
    pub asked: BTreeMap<String, Requested>,
    /// Variables whose text names one of these, such as `http://localhost:{PORT}`.
    pub env: BTreeMap<String, String>,
}

impl Requests {
    /// The requests of a target, and its other variables that wait for a service alone.
    pub(super) fn of(def: &TargetDef) -> (Self, BTreeMap<String, String>) {
        let asked = def.request.iter();
        let asked = asked.map(|(name, at)| (name.clone(), at.value)).collect();
        let texts = def.resource_env.iter();
        let texts = texts.map(|(name, text)| (name.clone(), text.value.clone()));
        let (env, served) = texts.partition(|(_, text)| names(text, &asked));
        (Self { asked, env }, served)
    }
}

fn names(text: &str, asked: &BTreeMap<String, Requested>) -> bool {
    let mut found = false;
    let read = expand(text, |name| {
        found |= asked.contains_key(name);
        Ok(String::new())
    });
    read.is_ok() && found
}
