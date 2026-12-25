//! Lint, format and type check of the boundaries. Boundaries of one project that ask for the same
//! run of a tool share it, so a tool never reads the same code twice.

mod tools;
mod wish;

use super::Model;
use super::groups::first;
use super::lane::Lane;
use super::out::{Out, place, placed};
use crate::config::form::keys::words::{Language, Text};
use std::collections::BTreeMap;
use wish::{Kind, Wish};

pub(crate) fn lower(model: &mut Model<'_>, lanes: &[Lane<'_>]) {
    let mut runs: Vec<Run<'_>> = Vec::new();
    for lane in lanes {
        let Some(language) = lane.language else {
            wish::without_language(model, lane);
            continue;
        };
        for kind in Kind::ALL {
            for wish in wish::of(model, lane, language.value, kind) {
                match runs.iter_mut().find(|run| run.wish.same_run(&wish)) {
                    Some(run) => run.join(lane, wish),
                    None => runs.push(Run {
                        lanes: vec![lane],
                        wish,
                    }),
                }
            }
        }
    }
    let mut names = BTreeMap::new();
    for run in &runs {
        let name = run.name(&names);
        names.insert(name.clone(), ());
        run.put(model, &name);
    }
}

/// A folder as a part of a name, or `main` for the main folder.
pub(super) fn word_of(folder: &str, main: &str) -> String {
    if folder.is_empty() {
        return main.to_owned();
    }
    let plain = |c: char| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' };
    let word: String = folder.chars().map(plain).collect();
    word.trim_matches('-').to_owned()
}

/// One run of one tool, and whose code it checks.
struct Run<'a> {
    lanes: Vec<&'a Lane<'a>>,
    wish: Wish,
}

impl<'a> Run<'a> {
    fn join(&mut self, lane: &'a Lane<'a>, wish: Wish) {
        self.lanes.push(lane);
        self.wish.paths = match (self.wish.paths.take(), wish.paths) {
            (Some(mut paths), Some(more)) => {
                paths.extend(more);
                Some(paths)
            }
            _ => None,
        };
        self.wish.except.extend(wish.except);
    }

    /// `api.lint` for one boundary, and `lint.<folder>` for several. A name that is taken gets the
    /// folder or the language too.
    fn name(&self, taken: &BTreeMap<String, ()>) -> String {
        let wish = &self.wish;
        let (kind, language) = (wish.kind.word(), wish.language.word());
        let folder = word_of(&wish.root.value, language);
        let also = |base: String| match &wish.also {
            Some(name) => format!("{base}-{name}"),
            None => base,
        };
        let names = match self.lanes.as_slice() {
            [lane] => [
                also(format!("{}.{kind}", lane.name)),
                also(format!("{}.{kind}-{folder}", lane.name)),
            ],
            _ => [
                also(format!("{kind}.{folder}")),
                also(format!("{kind}.{folder}-{language}")),
            ],
        };
        let free = names.iter().find(|name| !taken.contains_key(*name));
        let last = || format!("{}-{}", names[1], self.lanes[0].name);
        free.cloned().unwrap_or_else(last)
    }

    fn put(&self, model: &mut Model<'_>, name: &str) {
        let wish = &self.wish;
        let lane = self.lanes[0];
        let at = &wish.at;
        let mut out = Out::at(at);
        out.word(&["boundary"], at, lane.name);
        out.word(&["runner"], at, wish.runner.name());
        out.word(&["rung"], at, wish.kind.word());
        // A check that several boundaries share stands for each of them.
        if self.lanes.len() > 1 {
            let owners = self.lanes.iter();
            let owners: Vec<Text> = owners
                .map(|lane| placed(&lane.place(), lane.name.to_owned()))
                .collect();
            out.list(&["follows"], &owners);
        }
        out.set(&["root"], Some(&wish.root).filter(|root| !root.value.is_empty()));
        out.list(&["paths"], wish.paths.as_deref().unwrap_or_default());
        out.list(&["args"], &wish.args());
        out.set(&["all-targets"], wish.all_targets.as_ref());
        out.set(&["no-deps"], wish.no_deps.as_ref());
        out.set(&["project-file"], wish.project.as_ref());
        out.set(&["version"], wish.tool.version.as_ref());
        out.set(&["executable"], wish.tool.executable.as_ref());
        out.list(&["launcher"], &wish.tool.launcher);
        out.list(&["recipes"], &wish.recipes);
        let limit = &model.form.project.value.checks.limit;
        out.set(&["timeout"], first([limit]));
        model.target(name, out);
        self.without(model);
    }

    /// The files that the check leaves out on purpose, so a gate does not ask for them.
    fn without(&self, model: &mut Model<'_>) {
        if self.wish.kind == Kind::Format || self.wish.except.is_empty() {
            return;
        }
        let path = ["gate", "without-paths", self.wish.kind.word()];
        let mut all: Vec<Text> = self.wish.except.clone();
        if let Some(held) = model.waived.get(self.wish.kind.word()) {
            all.extend(held.iter().cloned());
        }
        all.sort_by(|a, b| a.value.cmp(&b.value));
        all.dedup_by(|a, b| a.value == b.value);
        model.out.list(&path, &all);
        model.waived.insert(self.wish.kind.word(), all);
    }
}

/// Whether the language has a check of this kind at all.
fn built(language: Language, kind: Kind) -> bool {
    match language {
        Language::Rust | Language::Python | Language::TypeScript => true,
        Language::JavaScript => kind != Kind::Typecheck,
        Language::Go | Language::C | Language::CSharp => false,
    }
}

/// A fault at an option that only Rust has.
fn only_rust(model: &mut Model<'_>, wish: &Wish) {
    if wish.language == Language::Rust {
        return;
    }
    let first = wish.features.first();
    let at = first.or(wish.platform.as_ref()).map(place);
    let switch = wish.all_targets.as_ref().or(wish.no_deps.as_ref());
    if let Some(at) = at.or(switch.map(place)) {
        model.fault(
            &at,
            "only Rust has `platform`, `features`, `all-targets` and `no-deps`",
        );
    }
}
