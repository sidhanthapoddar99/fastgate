//! Turns a read [`ProjectFile`] into the [`Config`] the rest of fast-gate uses: the selection
//! model, what each target runs, and the defaults. Checks that need one entry at a time live here;
//! checks that need the whole model, such as whether a name in `reaches` exists, belong to the
//! model's own validation in `fast-gate-select`.

use crate::de::Sourced;
use crate::duration;
use crate::project::{self, ProjectFile, RuleDef, TargetDef};
use fast_gate_diag::{Diagnostic, Location, codes};
use fast_gate_select::model::{DEFAULT_SET, Group};
use fast_gate_select::{
    GroupEdges, Model, Pattern, Rule, RuleAction, RuleOrigin, Rung, SelectionKind, Target, Tier,
};
use std::collections::BTreeMap;
use std::time::Duration;

/// A loaded project config.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// `project.id`, when the file sets one.
    pub project_id: Option<String>,
    /// `defaults.tier`.
    pub tier: Tier,
    /// `defaults.budget`.
    pub budget: Duration,
    /// Everything selection needs.
    pub model: Model,
    /// What each target runs, by target name.
    pub runs: BTreeMap<String, Run>,
}

/// What one target runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Run {
    /// A program and its arguments, run from the project root.
    Command { argv: Vec<String> },
}

/// Builds the config, or every fault found on the way.
pub fn resolve(file: &ProjectFile) -> Result<Config, Vec<Diagnostic>> {
    let mut faults = Vec::new();
    let budget = match duration::parse(&file.defaults.budget.value) {
        Ok(d) => d,
        Err(why) => {
            faults.push(fault(
                &codes::config::BAD_DURATION,
                &file.defaults.budget,
                format!("`{}` is not a duration: {why}", file.defaults.budget.value),
            ));
            Duration::ZERO
        }
    };
    let tier = tier(file.defaults.tier.value);
    let mut model = Model {
        ignore_untracked: patterns(&file.selection.ignore_untracked, &mut faults),
        ..Model::default()
    };
    for rule in &file.rule {
        if let Some(r) = explicit_rule(rule, &mut faults) {
            model.rules.push(r);
        }
    }
    for (name, group) in &file.group {
        check_name(name, group, "group", &mut faults);
        if let Some(g) = group_of(group, &mut faults) {
            model.groups.insert(name.clone(), g);
        }
    }
    let mut runs = BTreeMap::new();
    for (name, target) in &file.target {
        check_name(name, target, "target", &mut faults);
        if let Some(run) = run_of(target, &mut faults) {
            runs.insert(name.clone(), run);
        }
        if let Some(owns) = &target.value.owns {
            model.rules.push(Rule {
                paths: patterns(&owns.value, &mut faults),
                except: Vec::new(),
                action: RuleAction::Owner(name.clone()),
                origin: RuleOrigin::Owns {
                    target: name.clone(),
                },
                source: location(owns, &mut faults),
            });
        }
        let t = target_of(target, tier, &mut faults);
        model.targets.insert(name.clone(), t);
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    Ok(Config {
        project_id: file.project.id.as_ref().map(|s| s.value.clone()),
        tier,
        budget,
        model,
        runs,
    })
}

fn fault<T>(code: &'static fast_gate_diag::Code, at: &Sourced<T>, cause: String) -> Diagnostic {
    let diag = Diagnostic::error(code, format!("`{}`: {cause}", at.key));
    match at.source.location(&at.key) {
        Some(loc) => diag.at(loc),
        None => diag,
    }
}

/// The model needs a file location for everything it holds. Only options come from variables
/// or flags, so a model entry without a file means the loader is wrong.
fn location<T>(at: &Sourced<T>, faults: &mut Vec<Diagnostic>) -> Location {
    match at.source.location(&at.key) {
        Some(loc) => loc,
        None => {
            faults.push(Diagnostic::error(
                &codes::cli::INTERNAL,
                format!(
                    "`{}` came from {}, which cannot hold a model entry",
                    at.key, at.source
                ),
            ));
            Location::file("")
        }
    }
}

fn patterns(globs: &[Sourced<String>], faults: &mut Vec<Diagnostic>) -> Vec<Pattern> {
    globs
        .iter()
        .map(|g| Pattern {
            glob: g.value.clone(),
            source: location(g, faults),
        })
        .collect()
}

fn explicit_rule(rule: &Sourced<RuleDef>, faults: &mut Vec<Diagnostic>) -> Option<Rule> {
    let def = &rule.value;
    if def.paths.is_empty() {
        faults.push(fault(
            &codes::config::BAD_VALUE,
            rule,
            "`paths` is empty; a rule needs at least one glob".into(),
        ));
    }
    // `ignore = false` says nothing, so it counts as absent.
    let ignore = def.ignore.as_ref().is_some_and(|i| i.value);
    let action = match (&def.owner, ignore) {
        (Some(owner), false) => RuleAction::Owner(owner.value.clone()),
        (None, true) => RuleAction::Ignore,
        (Some(_), true) => {
            faults.push(fault(
                &codes::config::RULE_ACTION,
                rule,
                "the rule sets both `owner` and `ignore = true`; keep one".into(),
            ));
            return None;
        }
        (None, false) => {
            faults.push(fault(
                &codes::config::RULE_ACTION,
                rule,
                "the rule sets neither `owner` nor `ignore = true`".into(),
            ));
            return None;
        }
    };
    Some(Rule {
        paths: patterns(&def.paths, faults),
        except: patterns(&def.except, faults),
        action,
        origin: RuleOrigin::Explicit,
        source: location(rule, faults),
    })
}

fn group_of(group: &Sourced<project::GroupDef>, faults: &mut Vec<Diagnostic>) -> Option<Group> {
    let def = &group.value;
    let edges = match (&def.reaches, &def.selects) {
        (Some(r), None) => GroupEdges::Reaches(r.clone()),
        (None, Some(s)) => GroupEdges::Selects(s.clone()),
        (both, _) => {
            let cause = if both.is_some() {
                "the group sets both `reaches` and `selects`; keep one"
            } else {
                "the group sets neither `reaches` nor `selects`; an empty group is `reaches = []`"
            };
            faults.push(fault(&codes::config::GROUP_EDGES, group, cause.into()));
            return None;
        }
    };
    Some(Group {
        edges,
        description: def.description.clone(),
        source: location(group, faults),
    })
}

fn run_of(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) -> Option<Run> {
    match target.value.runner {
        project::Runner::Command => match &target.value.command {
            None => {
                let mut d = fault(
                    &codes::config::MISSING_KEY,
                    target,
                    "`command` is required when `runner = \"command\"`".into(),
                );
                if let Some(loc) = &mut d.location {
                    loc.key = Some(format!("{}.command", target.key));
                }
                faults.push(d);
                None
            }
            Some(argv) if argv.value.is_empty() || argv.value[0].is_empty() => {
                faults.push(fault(
                    &codes::config::BAD_VALUE,
                    argv,
                    "the command is empty; give the program and its arguments".into(),
                ));
                None
            }
            Some(argv) => Some(Run::Command {
                argv: argv.value.clone(),
            }),
        },
    }
}

fn target_of(
    target: &Sourced<TargetDef>,
    default_tier: Tier,
    faults: &mut Vec<Diagnostic>,
) -> Target {
    let def = &target.value;
    Target {
        rung: match def.rung {
            project::Rung::Lint => Rung::Lint,
            project::Rung::Format => Rung::Format,
            project::Rung::Typecheck => Rung::Typecheck,
            project::Rung::Test => Rung::Test,
        },
        selection: match def.selection {
            project::Selection::Default => SelectionKind::Default,
            project::Selection::Affected => SelectionKind::Affected,
            project::Selection::OptIn => SelectionKind::OptIn,
        },
        tier: def.tier.map_or(default_tier, tier),
        reaches: def.reaches.clone(),
        reads: patterns(&def.reads, faults),
        covered_by: def.covered_by.clone(),
        description: def.description.clone(),
        source: location(target, faults),
    }
}

fn tier(t: project::Tier) -> Tier {
    match t {
        project::Tier::Fast => Tier::Fast,
        project::Tier::Heavy => Tier::Heavy,
    }
}

/// A target or group name: ASCII letters, digits, `-` and `_`, starting with a letter or digit.
fn check_name<T>(name: &str, at: &Sourced<T>, what: &str, faults: &mut Vec<Diagnostic>) {
    let first_ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if first_ok && rest_ok {
        return;
    }
    let why = if name.starts_with('@') {
        format!("names that start with `@` are reserved, such as `{DEFAULT_SET}`")
    } else {
        "use ASCII letters, digits, `-` and `_`, starting with a letter or a digit".to_owned()
    };
    faults.push(fault(
        &codes::config::BAD_NAME,
        at,
        format!("`{name}` is not a valid {what} name: {why}"),
    ));
}
