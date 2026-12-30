//! What one boundary asks of lint, format or type check, for each project that it has code in.

use super::absent::Lack;
use super::projects::{Part, calls};
use super::settings::settings;
use super::tools::{self, Chosen};
use super::{built, paths};
use crate::config::de::Sourced;
use crate::config::form::keys::boundary::Switch;
use crate::config::form::keys::words::{Language, Text, Texts};
use crate::config::form::lower::lane::{Lane, Usual};
use crate::config::form::lower::out::{Place, place, placed};
use crate::config::form::lower::{Model, recipe};
use crate::config::keys::target::Runner;
use std::collections::BTreeSet;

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
    pub(crate) alone: bool,
    pub(crate) project: Option<Text>,
    /// The project that it looks at, when others stand beside it.
    pub(crate) part: Part,
    pub(crate) recipes: Texts,
    pub(crate) except: Texts,
    /// What it checks below `root`. Empty for a tool that knows by itself.
    pub(crate) paths: Texts,
    /// The packages of the boundary, for a tool that takes them by name.
    pub(crate) packages: Texts,
}

impl Wish {
    /// Whether one run of the tool answers both, also for the code of two boundaries.
    pub(crate) fn same_run(&self, other: &Self) -> bool {
        !self.alone
            && !other.alone
            && self.kind == other.kind
            && self.also == other.also
            && self.asks_as(other)
            && !paths::clash(&self.paths, &other.paths)
    }

    /// Whether both make the same call over the same code, whatever their names.
    pub(crate) fn same_call(&self, other: &Self) -> bool {
        let sorted = |list: &[Text]| BTreeSet::from_iter(words(list));
        !self.alone
            && !other.alone
            && self.kind == other.kind
            && self.asks_as(other)
            && sorted(&self.packages) == sorted(&other.packages)
            && words(&paths::shortest(&self.paths)) == words(&paths::shortest(&other.paths))
    }

    fn asks_as(&self, other: &Self) -> bool {
        let word = |at: &Option<Text>| at.as_ref().map(|at| at.value.clone());
        // Both switches of clippy are on where nobody sets them.
        let flag = |at: &Option<Sourced<bool>>| at.as_ref().is_none_or(|at| at.value);
        self.runner == other.runner
            && self.tool.same(&other.tool)
            && self.root.value == other.root.value
            && words(&self.options()) == words(&other.options())
            && flag(&self.all_targets) == flag(&other.all_targets)
            && flag(&self.no_deps) == flag(&other.no_deps)
            && word(&self.project) == word(&other.project)
    }

    /// Whether a run of clippy for the lint says all that this type check would.
    pub(crate) fn is_in_lint(&self, lint: &Self) -> bool {
        let as_lint = |wish: &Self| wish.runner == Runner::Clippy && wish.kind != Kind::Format;
        as_lint(self) && as_lint(lint) && self.asks_as(lint)
    }

    /// Apply exceptions once, after the boundaries sharing a rustfmt call have joined.
    pub(super) fn operands(&self) -> Texts {
        if self.runner == Runner::Rustfmt {
            paths::whole_except(&self.root, &self.except)
        } else {
            paths::shortest(&self.paths)
        }
    }

    /// The words for the tool.
    pub(crate) fn args(&self) -> Texts {
        let mut args = self.options();
        let named = self.packages.iter();
        args.extend(named.map(|at| placed(at, format!("--package={}", at.value))));
        args
    }

    /// The words that say how to check, not what.
    fn options(&self) -> Texts {
        let mut args = Vec::new();
        if let Some(platform) = &self.platform {
            args.push(placed(platform, format!("--target={}", platform.value)));
        }
        if let Some(first) = self.features.first() {
            let names: Vec<&str> = self.features.iter().map(|at| at.value.as_str()).collect();
            args.push(placed(first, format!("--features={}", names.join(","))));
        }
        args.extend(self.flags.iter().cloned());
        args
    }
}

fn words(list: &[Text]) -> Vec<String> {
    list.iter().map(|at| at.value.clone()).collect()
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

/// Every run of `kind` that the boundary asks for. Without one, what is missing for it, or nothing
/// when a person turned it off or the boundary has no file for it.
pub(crate) fn of(
    model: &mut Model<'_>,
    lane: &Lane<'_>,
    language: Language,
    kind: Kind,
) -> Result<Vec<Wish>, Option<Lack>> {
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
        return Err(found.and_then(|_| Lack::of_language(language, kind)));
    }
    let Some((settings, said)) = found else {
        return Err(None);
    };
    if let Some(at) = settings.of_rust().filter(|_| language != Language::Rust) {
        let why = "only Rust has `platform`, `features`, `all-targets` and `no-deps`";
        model.fault(&at, why);
    }
    let types = self::settings(boundary.typecheck.as_ref(), usual.typecheck.as_ref());
    let (mut wishes, mut lack) = (Vec::new(), None);
    for root in &lane.roots {
        let Some((runner, tool)) = tools::choose(model, &usual, language, kind, (root, &said))
        else {
            lack = Some(Lack::of_tool(language, kind));
            continue;
        };
        let (mut paths, mut packages) = (Vec::new(), Vec::new());
        if (runner == Runner::Rustfmt || paths::reads_project(runner))
            && !settings.except.is_empty()
            && paths::of(model.facts, lane, (&root.value, runner), &settings.except).is_empty()
        {
            continue;
        }
        if language == Language::Rust {
            let mut found = model.facts.cargo_packages(&root.value, &lane.globs);
            if found.is_empty() {
                lack = Lack::of_package(model, lane);
            } else if !settings.except.is_empty() {
                let left_out = paths::excluded(&settings.except);
                found = model
                    .facts
                    .cargo_packages_except(&root.value, &lane.globs, &left_out);
            }
            packages.extend(found.into_iter().map(|name| placed(&lane.place(), name)));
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
        let calls = match calls(model, (root, runner, tool), &settings.projects) {
            Ok(calls) => calls,
            Err(why) => {
                lack = Some(why);
                continue;
            }
        };
        let each = runs
            .iter()
            .flat_map(|run| calls.iter().map(move |call| (run, call)));
        for ((also, more, at), call) in each {
            let wish = Wish {
                kind,
                language,
                at: at.clone().unwrap_or_else(|| lane.place()),
                runner,
                tool: call.tool.clone(),
                root: call.root.clone(),
                also: also.cloned(),
                flags: more.flags.clone(),
                platform: more.platform.clone().or_else(|| boundary.platform.clone()),
                features: more.features.clone(),
                all_targets: also
                    .is_none()
                    .then(|| settings.all_targets.clone())
                    .flatten(),
                no_deps: also.is_none().then(|| settings.no_deps.clone()).flatten(),
                alone: more.alone.as_ref().is_some_and(|at| at.value),
                project: call.project.clone(),
                part: call.part.clone(),
                recipes: names(model, recipes),
                except: settings.except.clone(),
                paths: paths.clone(),
                packages: packages.clone(),
            };
            wishes.push(cargo_wide(model, wish));
        }
    }
    match wishes.is_empty() {
        false => Ok(wishes),
        true => Err(lack),
    }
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

pub(super) fn not_built(language: Language, kind: Kind) -> String {
    let (language, kind) = (language.word(), kind.word());
    match language {
        "javascript" => "JavaScript has no type check".to_owned(),
        _ => format!("{language} has no {kind} in fastgate yet; use `custom`"),
    }
}
