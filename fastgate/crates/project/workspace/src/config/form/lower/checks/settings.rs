//! What a boundary and its language say for one kind of check, in one shape.

use crate::config::de::Sourced;
use crate::config::form::keys::boundary::{Format, Lint, More, Switch, Typecheck};
use crate::config::form::keys::words::Texts;
use crate::config::form::lower::out::{Place, place};
use std::collections::BTreeMap;

/// The settings of a kind in one shape.
#[derive(Default)]
pub(super) struct Settings {
    pub(super) except: Texts,
    pub(super) more: More,
    pub(super) all_targets: Option<Sourced<bool>>,
    pub(super) no_deps: Option<Sourced<bool>>,
    pub(super) projects: Texts,
    pub(super) recipes: Texts,
    pub(super) also: BTreeMap<String, Sourced<More>>,
}

impl Settings {
    /// The first of the settings that only Rust's tools have.
    pub(super) fn of_rust(&self) -> Option<Place> {
        let runs = [&self.more]
            .into_iter()
            .chain(self.also.values().map(|at| &at.value));
        let mut named = runs.filter_map(|more| more.features.first().or(more.platform.as_ref()));
        let switch = self.all_targets.as_ref().or(self.no_deps.as_ref());
        named.next().map(place).or(switch.map(place))
    }
}

impl From<Lint> for Settings {
    fn from(lint: Lint) -> Self {
        Self {
            except: lint.except,
            more: More {
                flags: lint.flags,
                platform: lint.platform,
                features: lint.features,
                alone: lint.alone,
            },
            all_targets: lint.all_targets,
            no_deps: lint.no_deps,
            also: lint.also,
            ..Self::default()
        }
    }
}

impl From<Format> for Settings {
    fn from(format: Format) -> Self {
        Self {
            except: format.except,
            more: More {
                flags: format.flags,
                alone: format.alone,
                ..More::default()
            },
            ..Self::default()
        }
    }
}

impl From<Typecheck> for Settings {
    fn from(check: Typecheck) -> Self {
        Self {
            except: check.except,
            more: More {
                flags: check.flags,
                platform: check.platform,
                features: check.features,
                alone: check.alone,
            },
            all_targets: check.all_targets,
            no_deps: check.no_deps,
            projects: check.project.map_or_else(Vec::new, |at| at.each()),
            recipes: check.recipes,
            also: check.also,
        }
    }
}

/// The boundary's own word, else the language's file, else the normal check. `None` is off. What a
/// language turns off, a boundary can turn on again.
pub(super) fn settings<T: Default + Clone + Into<Settings>>(
    own: Option<&Sourced<Switch<T>>>,
    usual: Option<&Sourced<Switch<T>>>,
) -> Option<(Settings, Option<Place>)> {
    let mut made: Settings = match usual.map(|usual| usual.value.on()) {
        Some(Some(usual)) => usual.into(),
        Some(None) if own.is_none() => return None,
        Some(None) | None => Settings::default(),
    };
    let Some(at) = own else {
        return Some((made, usual.map(place)));
    };
    let own: Settings = at.value.on()?.into();
    // What the language leaves out holds for its files in every boundary.
    made.except.extend(own.except);
    if !own.more.flags.is_empty() {
        made.more.flags = own.more.flags;
    }
    if !own.more.features.is_empty() {
        made.more.features = own.more.features;
    }
    if !own.projects.is_empty() {
        made.projects = own.projects;
    }
    if !own.recipes.is_empty() {
        made.recipes = own.recipes;
    }
    made.more.platform = own.more.platform.or(made.more.platform);
    made.more.alone = own.more.alone.or(made.more.alone);
    made.all_targets = own.all_targets.or(made.all_targets);
    made.no_deps = own.no_deps.or(made.no_deps);
    made.also.extend(own.also);
    Some((made, Some(place(at))))
}
