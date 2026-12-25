//! What one boundary asks of lint, format or type check, for each project that it has code in.

use super::tools::{self, Chosen};
use super::{built, only_rust, paths};
use crate::config::de::Sourced;
use crate::config::form::keys::boundary::{Format, Lint, More, Switch, Typecheck};
use crate::config::form::keys::words::{Language, Text, Texts};
use crate::config::form::lower::lane::{Lane, Usual};
use crate::config::form::lower::out::{Place, place, placed};
use crate::config::form::lower::{Model, recipe};
use crate::config::keys::target::Runner;
use std::collections::BTreeMap;

/// The three checks that come by themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Lint,
    Format,
    Typecheck,
}

impl Kind {
    pub(crate) const ALL: [Self; 3] = [Self::Lint, Self::Format, Self::Typecheck];

    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Format => "format",
            Self::Typecheck => "typecheck",
        }
    }
}

/// One run of one tool over a boundary's code in one project.
pub(crate) struct Wish {
    pub(crate) kind: Kind,
    pub(crate) language: Language,
    pub(crate) at: Place,
    pub(crate) runner: Runner,
    pub(crate) tool: Chosen,
    pub(crate) root: Text,
    /// The name of a further run.
    pub(crate) also: Option<String>,
    pub(crate) flags: Texts,
    pub(crate) platform: Option<Text>,
    pub(crate) features: Texts,
    pub(crate) all_targets: Option<Sourced<bool>>,
    pub(crate) no_deps: Option<Sourced<bool>>,
    pub(crate) project: Option<Text>,
    pub(crate) recipes: Texts,
    pub(crate) except: Texts,
    /// What it checks below `root`. Empty for a tool that knows by itself.
    pub(crate) paths: Texts,
    /// The packages of the boundary, for a tool that takes them by name.
    pub(crate) packages: Texts,
}

impl Wish {
    /// Whether one run of the tool answers both.
    pub(crate) fn same_run(&self, other: &Self) -> bool {
        self.kind == other.kind && self.asks_as(other) && !paths::clash(&self.paths, &other.paths)
    }

    fn asks_as(&self, other: &Self) -> bool {
        let words = |list: &[Text]| list.iter().map(|at| at.value.clone()).collect::<Vec<_>>();
        let word = |at: &Option<Text>| at.as_ref().map(|at| at.value.clone());
        let flag = |at: &Option<Sourced<bool>>| at.as_ref().map(|at| at.value);
        self.runner == other.runner
            && self.tool.same(&other.tool)
            && self.root.value == other.root.value
            && self.also == other.also
            && words(&self.flags) == words(&other.flags)
            && word(&self.platform) == word(&other.platform)
            && words(&self.features) == words(&other.features)
            && flag(&self.all_targets) == flag(&other.all_targets)
            && flag(&self.no_deps) == flag(&other.no_deps)
            && word(&self.project) == word(&other.project)
    }

    /// Whether a run of clippy for the lint says all that this type check would.
    pub(crate) fn is_in_lint(&self, lint: &Self) -> bool {
        let as_lint = |wish: &Self| wish.runner == Runner::Clippy && wish.kind != Kind::Format;
        as_lint(self) && as_lint(lint) && self.asks_as(lint)
    }

    /// The words for the tool.
    pub(crate) fn args(&self) -> Texts {
        let mut args = Vec::new();
        if let Some(platform) = &self.platform {
            args.push(placed(platform, format!("--target={}", platform.value)));
        }
        if let Some(first) = self.features.first() {
            let names: Vec<&str> = self.features.iter().map(|at| at.value.as_str()).collect();
            args.push(placed(first, format!("--features={}", names.join(","))));
        }
        args.extend(self.flags.iter().cloned());
        let named = self.packages.iter();
        args.extend(named.map(|at| placed(at, format!("--package={}", at.value))));
        args
    }
}

/// The settings of a kind in one shape.
#[derive(Default)]
struct Settings {
    except: Texts,
    more: More,
    all_targets: Option<Sourced<bool>>,
    no_deps: Option<Sourced<bool>>,
    project: Option<Text>,
    recipes: Texts,
    also: BTreeMap<String, Sourced<More>>,
}

impl From<Lint> for Settings {
    fn from(lint: Lint) -> Self {
        Self {
            except: lint.except,
            more: More {
                flags: lint.flags,
                platform: lint.platform,
                features: lint.features,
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
            },
            all_targets: check.all_targets,
            no_deps: check.no_deps,
            project: check.project,
            recipes: check.recipes,
            also: check.also,
        }
    }
}

/// The boundary's own word, else the language's file, else the normal check. `None` is off.
fn settings<T: Default + Clone + Into<Settings>>(
    own: Option<&Sourced<Switch<T>>>,
    usual: Option<&Sourced<Switch<T>>>,
) -> Option<(Settings, Option<Place>)> {
    let mut made: Settings = match usual {
        Some(usual) => usual.value.on()?.into(),
        None => Settings::default(),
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
    if !own.recipes.is_empty() {
        made.recipes = own.recipes;
    }
    made.more.platform = own.more.platform.or(made.more.platform);
    made.all_targets = own.all_targets.or(made.all_targets);
    made.no_deps = own.no_deps.or(made.no_deps);
    made.project = own.project.or(made.project);
    made.also.extend(own.also);
    Some((made, Some(place(at))))
}

/// A check needs a language. `false` says nothing new and is allowed.
pub(crate) fn without_language(model: &mut Model<'_>, lane: &Lane<'_>) {
    let boundary = lane.boundary();
    let on = [
        on_place(boundary.lint.as_ref()),
        on_place(boundary.format.as_ref()),
        on_place(boundary.typecheck.as_ref()),
    ];
    for at in on.into_iter().flatten() {
        model.fault(
            &at,
            "needs the `language` of the boundary; else use `custom`",
        );
    }
}

fn on_place<T: Default + Clone>(at: Option<&Sourced<Switch<T>>>) -> Option<Place> {
    at.filter(|at| at.value.on().is_some()).map(place)
}

/// Every run of `kind` that the boundary asks for.
pub(crate) fn of(
    model: &mut Model<'_>,
    lane: &Lane<'_>,
    language: Language,
    kind: Kind,
) -> Vec<Wish> {
    let boundary = lane.boundary();
    let usual = Usual::of(&model.form.languages, language);
    let (found, on) = match kind {
        Kind::Lint => (
            settings(boundary.lint.as_ref(), usual.lint.as_ref()),
            on_place(boundary.lint.as_ref()),
        ),
        Kind::Format => (
            settings(boundary.format.as_ref(), usual.format.as_ref()),
            on_place(boundary.format.as_ref()),
        ),
        Kind::Typecheck => (
            settings(boundary.typecheck.as_ref(), usual.typecheck.as_ref()),
            on_place(boundary.typecheck.as_ref()),
        ),
    };
    if !built(language, kind) {
        if let Some(at) = on {
            model.fault(&at, not_built(language, kind));
        }
        return Vec::new();
    }
    let Some((settings, said)) = found else {
        return Vec::new();
    };
    let types = self::settings(boundary.typecheck.as_ref(), usual.typecheck.as_ref());
    let mut wishes = Vec::new();
    for root in &lane.roots {
        let Some((runner, tool)) = tools::choose(model, &usual, language, kind, (root, &said))
        else {
            continue;
        };
        let (mut paths, mut packages) = (Vec::new(), Vec::new());
        if language == Language::Rust {
            let found = model
                .facts
                .cargo_packages(&root.value, &lane.globs)
                .into_iter();
            packages.extend(found.map(|name| placed(&lane.place(), name)));
        } else if !paths::reads_project(runner) {
            paths = paths::of(model.facts, lane, (&root.value, runner), &settings.except);
        }
        if packages.is_empty() && paths.is_empty() && !paths::reads_project(runner) {
            continue;
        }
        // Clippy checks the types on its way, so its lint reads what the type check reads.
        let recipes = match (&types, kind, runner) {
            (Some((types, _)), Kind::Lint, Runner::Clippy) => &types.recipes,
            _ => &settings.recipes,
        };
        let mut runs = vec![(None, &settings.more, said.clone())];
        let further = settings.also.iter();
        runs.extend(further.map(|(name, more)| (Some(name), &more.value, Some(place(more)))));
        for (also, more, at) in runs {
            let wish = Wish {
                kind,
                language,
                at: at.unwrap_or_else(|| lane.place()),
                runner,
                tool: tool.clone(),
                root: root.clone(),
                also: also.cloned(),
                flags: more.flags.clone(),
                platform: more.platform.clone().or_else(|| boundary.platform.clone()),
                features: more.features.clone(),
                all_targets: also
                    .is_none()
                    .then(|| settings.all_targets.clone())
                    .flatten(),
                no_deps: also.is_none().then(|| settings.no_deps.clone()).flatten(),
                project: settings.project.clone(),
                recipes: names(model, recipes),
                except: settings.except.clone(),
                paths: paths.clone(),
                packages: packages.clone(),
            };
            only_rust(model, &wish);
            wishes.push(cargo_wide(model, wish));
        }
    }
    wishes
}

fn names(model: &Model<'_>, recipes: &[Text]) -> Texts {
    let files = &model.form.recipes;
    let names = recipes.iter().flat_map(|at| recipe::named(files, at));
    names.collect()
}

/// Rust's file has a normal value for the two switches of clippy.
fn cargo_wide(model: &Model<'_>, mut wish: Wish) -> Wish {
    let rust = &model.form.languages.rust;
    match wish.runner {
        Runner::Clippy => {
            wish.all_targets = wish.all_targets.or_else(|| rust.all_targets.clone());
            wish.no_deps = wish.no_deps.or_else(|| rust.no_deps.clone());
        }
        // rustfmt looks at the files, so it has one run for every system.
        Runner::Rustfmt => wish.platform = None,
        _ => {}
    }
    wish
}

fn not_built(language: Language, kind: Kind) -> String {
    let (language, kind) = (language.word(), kind.word());
    match language {
        "javascript" => "JavaScript has no type check".to_owned(),
        _ => format!("{language} has no {kind} in fastgate yet; use `custom`"),
    }
}
