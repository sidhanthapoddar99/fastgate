//! Ownership rules: each `[[rule]]` and each target's `owns`, with their globs and the one action
//! a rule takes.

use super::resolve::location;
use crate::de::Sourced;
use crate::keys::project::{RuleDef, TargetDef};
use fast_gate_diag::{Diagnostic, codes};
use fast_gate_select::{Pattern, Rule, RuleAction, RuleOrigin};

/// A target's `owns` as a rule. Rules from `owns` come after every explicit rule, in target-name
/// order, which is the order targets are read in.
pub(super) fn owns_rule(
    name: &str,
    target: &Sourced<TargetDef>,
    faults: &mut Vec<Diagnostic>,
) -> Option<Rule> {
    let owns = target.value.owns.as_ref()?;
    if owns.value.is_empty() {
        faults.push(owns.diagnostic(
            &codes::config::BAD_VALUE,
            "is empty; leave `owns` out, or give it at least one glob",
        ));
        return None;
    }
    Some(Rule {
        paths: patterns(&owns.value, faults),
        except: Vec::new(),
        action: RuleAction::Owner(name.to_owned()),
        origin: RuleOrigin::Owns {
            target: name.to_owned(),
        },
        source: location(owns, faults),
    })
}

pub(super) fn patterns(globs: &[Sourced<String>], faults: &mut Vec<Diagnostic>) -> Vec<Pattern> {
    globs
        .iter()
        .map(|g| Pattern {
            glob: g.value.clone(),
            source: location(g, faults),
        })
        .collect()
}

/// The one action a rule takes: `owner = "<name>"` or `ignore = true`. `ignore = false` is an
/// error, not an absent key, because a rule that says what it does not do is a guess.
fn rule_action(rule: &Sourced<RuleDef>, faults: &mut Vec<Diagnostic>) -> Option<RuleAction> {
    let def = &rule.value;
    if let Some(ignore) = def.ignore.as_ref().filter(|i| !i.value) {
        faults.push(ignore.diagnostic(
            &codes::config::BAD_VALUE,
            "can only be `true`; to give the paths an owner, set `owner` and leave `ignore` out",
        ));
        return None;
    }
    let why = match (&def.owner, &def.ignore) {
        (Some(owner), None) => return Some(RuleAction::Owner(owner.value.clone())),
        (None, Some(_)) => return Some(RuleAction::Ignore),
        (Some(_), Some(_)) => "the rule sets both `owner` and `ignore = true`; keep one",
        (None, None) => "the rule sets neither `owner` nor `ignore = true`",
    };
    faults.push(rule.diagnostic(&codes::config::RULE_ACTION, why));
    None
}

pub(super) fn explicit_rule(rule: &Sourced<RuleDef>, faults: &mut Vec<Diagnostic>) -> Option<Rule> {
    let def = &rule.value;
    if def.paths.is_empty() {
        faults.push(rule.diagnostic(
            &codes::config::BAD_VALUE,
            "`paths` is empty; a rule needs at least one glob",
        ));
    }
    let action = rule_action(rule, faults)?;
    Some(Rule {
        paths: patterns(&def.paths, faults),
        except: patterns(&def.except, faults),
        action,
        origin: RuleOrigin::Explicit,
        source: location(rule, faults),
    })
}
