//! What leads from a change to each target. The key of a target asks this, so that it holds every
//! file whose change selects the target.

use crate::select::model::{Model, RuleAction};
use crate::select::reach::reach;
use crate::select::rung::propagate;
use std::collections::{BTreeMap, BTreeSet};

/// What selects each target beside its own `reads`, also one that only runs when it is named.
#[derive(Debug, Default)]
pub struct Leads {
    /// The rules, by their index, whose owner reaches the target or a name that it follows.
    /// [`deciding_rules`](super::deciding_rules) says which rules take a path.
    pub rules: BTreeMap<String, BTreeSet<usize>>,
    /// The targets whose selection selects the check unit too.
    pub followed: BTreeMap<String, BTreeSet<String>>,
}

impl Leads {
    pub(super) fn of(model: &Model) -> Self {
        let mut rules = BTreeMap::<String, BTreeSet<usize>>::new();
        for (index, rule) in model.rules.iter().enumerate() {
            if let RuleAction::Owner(owner) = &rule.action {
                for name in reach(model, owner).names() {
                    rules.entry(name).or_default().insert(index);
                }
            }
        }
        propagate(model, &mut rules);
        rules.retain(|name, _| model.targets.contains_key(name));
        let own = |name: &String| (name.clone(), BTreeSet::from([name.clone()]));
        let mut followed: BTreeMap<_, _> = model.targets.keys().map(own).collect();
        propagate(model, &mut followed);
        followed.retain(|name, all| {
            all.remove(name);
            !all.is_empty()
        });
        Self { rules, followed }
    }
}
