//! Lint, format and type check of the boundaries. Boundaries of one project that ask for the same
//! run of a tool share it, so a tool never reads the same code twice.

mod absent;
mod paths;
mod projects;
mod settings;
mod tools;
mod wish;

use super::Model;
use super::custom::rung;
use super::groups::first;
use super::lane::Lane;
use super::out::{Out, placed};
use crate::config::form::facts::Globs;
use crate::config::form::keys::words::{Language, Text};
use crate::config::keys::target::Runner;
pub use absent::{Absent, Lack};
use projects::Part;
pub(crate) use tools::named as known_tool;
pub(crate) use wish::Kind;
use wish::Wish;

pub(crate) fn lower(model: &mut Model<'_>, lanes: &[Lane<'_>]) {
    let runs = asked(model, lanes);
    let lints: Vec<Option<usize>> = runs.iter().map(|run| lint_of(run, &runs)).collect();
    let mut names = Vec::<String>::new();
    for (run, lint) in runs.iter().zip(&lints) {
        names.push(match lint {
            Some(_) => String::new(),
            None => run.name(&names),
        });
    }
    let mut kinds = Vec::new();
    for (at, run) in runs.into_iter().enumerate() {
        run.known_as(model, &names[lints[at].unwrap_or(at)]);
        if lints[at].is_none() {
            kinds.extend(run.answers());
            run.put(model, &names[at]);
        }
    }
    gate(model, &kinds);
}

/// Every run that some boundary asks for. Boundaries that ask for the same share it.
fn asked<'a>(model: &mut Model<'_>, lanes: &'a [Lane<'a>]) -> Vec<Run<'a>> {
    let mut runs: Vec<Run<'_>> = Vec::new();
    for lane in lanes {
        let Some(language) = lane.language else {
            wish::without_language(model, lane);
            continue;
        };
        for kind in Kind::ALL {
            let wishes = wish::of(model, lane, language.value, kind).unwrap_or_else(|why| {
                unchecked(model, kind, &lane.boundary().paths);
                if let Some(why) = why {
                    absent::keep(model, lane, kind, why);
                }
                Vec::new()
            });
            for wish in wishes {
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
    runs
}

/// The lint among `runs` that does the work of this type check. Clippy checks the types on its way,
/// so a type check of its own would do that twice.
fn lint_of(run: &Run<'_>, runs: &[Run<'_>]) -> Option<usize> {
    let holds = |other: &Run<'_>| {
        other.wish.kind == Kind::Lint && run.wish.is_in_lint(&other.wish) && run.is_part_of(other)
    };
    let types = run.wish.kind == Kind::Typecheck;
    types.then(|| runs.iter().position(holds)).flatten()
}

/// The gate asks for a check of each changed file. It asks for none where the config says that
/// there is none, or where the project has no such tool.
fn unchecked(model: &mut Model<'_>, kind: Kind, paths: &[Text]) {
    if kind == Kind::Format {
        return;
    }
    let held = model.waived.entry(kind.word()).or_default();
    let new = paths.iter().filter(|at| !at.value.starts_with('!'));
    for at in new {
        if held.iter().all(|known| known.value != at.value) {
            held.push(at.clone());
        }
    }
}

/// What the gate does without: the files that no check looks at, and each kind of check that no
/// boundary has although `gate.without` doesn't say so.
fn gate(model: &mut Model<'_>, checked: &[Kind]) {
    let project = &model.form.project;
    let without = &project.value.gate.without;
    let mut empty = Vec::<Text>::new();
    let customs = model.form.boundaries.values();
    let customs = customs.flat_map(|at| at.value.custom.values());
    let customs: Vec<&str> = customs.map(|at| rung(at.value.kind.value)).collect();
    for kind in [Kind::Lint, Kind::Typecheck] {
        let word = kind.word();
        if !checked.contains(&kind)
            && !customs.contains(&word)
            && without.iter().all(|at| at.value.name() != word)
        {
            empty.push(placed(project, word.to_owned()));
        }
        if let Some(paths) = model.waived.get(word) {
            model.out.list(&["gate", "unchecked", word], paths);
        }
    }
    model.out.list(&["gate", "empty"], &empty);
}

/// A folder as a part of a name, or `main` for the main folder.
pub(super) fn word_of(folder: &str, main: &str) -> String {
    if folder.is_empty() {
        return main.to_owned();
    }
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() || c == '_' {
            c
        } else {
            '-'
        }
    };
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
        // Two roots of one boundary can lead to the same project.
        if self.lanes.iter().all(|held| held.name != lane.name) {
            self.lanes.push(lane);
        }
        self.wish.paths.extend(wish.paths);
        self.wish.packages.extend(wish.packages);
        self.wish.except.extend(wish.except);
        let held = &mut self.wish.recipes;
        for recipe in wish.recipes {
            if held.iter().all(|known| known.value != recipe.value) {
                held.push(recipe);
            }
        }
    }

    /// Whether `other` checks at least the same packages.
    fn is_part_of(&self, other: &Self) -> bool {
        let named = |at: &Text| {
            other
                .wish
                .packages
                .iter()
                .any(|held| held.value == at.value)
        };
        self.wish.packages.iter().all(named)
    }

    /// The kinds of check that a pass of this one counts for.
    fn answers(&self) -> Vec<Kind> {
        match (self.wish.kind, self.wish.runner) {
            (Kind::Lint, Runner::Clippy) => vec![Kind::Lint, Kind::Typecheck],
            // The gate's lint stands for the format too.
            (Kind::Format, _) => vec![Kind::Lint],
            (kind, _) => vec![kind],
        }
    }

    /// `api.lint` for one boundary, and `lint.<folder>` for several. A name that is taken gets the
    /// folder or the language too. One of several projects of TypeScript stands behind.
    fn name(&self, taken: &[String]) -> String {
        let wish = &self.wish;
        let (kind, language) = (wish.kind.word(), wish.language.word());
        let folder = word_of(&wish.root.value, language);
        let with = |base: String, part: &str| {
            let also = wish.also.as_deref().unwrap_or_default();
            let more = [part, also].into_iter().filter(|word| !word.is_empty());
            more.fold(base, |name, word| format!("{name}-{word}"))
        };
        let Part { of_code, of_root } = &wish.part;
        let names = match self.lanes.as_slice() {
            [lane] => [
                with(format!("{}.{kind}", lane.name), of_code),
                with(format!("{}.{kind}-{folder}", lane.name), of_root),
            ],
            _ => [
                with(format!("{kind}.{folder}"), of_root),
                with(format!("{kind}.{folder}-{language}"), of_root),
            ],
        };
        let free = names.iter().find(|name| !taken.contains(name));
        let last = || format!("{}-{}", names[1], self.lanes[0].name);
        free.cloned().unwrap_or_else(last)
    }

    /// Each boundary finds the check `name` by its own words, such as `api.lint`.
    fn known_as(&self, model: &mut Model<'_>, name: &str) {
        let also = self.wish.also.iter().map(|also| format!("-{also}"));
        let also: String = also.collect();
        for lane in &self.lanes {
            let own = format!("{}.{}{also}", lane.name, self.wish.kind.word());
            model.names.entry(own).or_default().insert(name.to_owned());
        }
    }

    /// Every package of the workspace is the whole of it, and then a new one is in by itself.
    fn packages(&mut self, model: &Model<'_>) {
        let packages = &mut self.wish.packages;
        packages.sort_by(|a, b| a.value.cmp(&b.value));
        packages.dedup_by(|a, b| a.value == b.value);
        let all = model
            .facts
            .cargo_packages(&self.wish.root.value, &Globs::all());
        if self.wish.runner == Runner::Rustfmt || packages.len() == all.len() {
            packages.clear();
        }
    }

    /// What the tests of its boundaries read elsewhere, because the types can come from there too,
    /// such as those of a JSON file. A tool that only goes over its own files reads none of it.
    fn reads(&self) -> Vec<Text> {
        let boundaries = self.lanes.iter().map(|lane| lane.boundary());
        let all = boundaries.flat_map(|boundary| {
            let groups = boundary.groups();
            let own = groups.flat_map(|(_, group)| &group.value.reads);
            boundary.reads.iter().flatten().chain(own)
        });
        let mut reads = Vec::<Text>::new();
        for at in all {
            if reads.iter().all(|known| known.value != at.value) {
                reads.push(at.clone());
            }
        }
        reads
    }

    fn put(mut self, model: &mut Model<'_>, name: &str) {
        self.packages(model);
        unchecked(model, self.wish.kind, &self.wish.except);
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
        out.set(
            &["root"],
            Some(&wish.root).filter(|root| !root.value.is_empty()),
        );
        out.list(&["paths"], &paths::shortest(&wish.paths));
        if wish.kind == Kind::Typecheck && wish.runner != Runner::Clippy {
            out.list(&["reads"], &self.reads());
        }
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
    }
}

/// Whether the language has a check of this kind at all.
fn built(language: Language, kind: Kind) -> bool {
    match language {
        Language::Rust | Language::TypeScript => true,
        Language::Python => kind != Kind::Format,
        Language::JavaScript => kind != Kind::Typecheck,
        Language::Go | Language::C | Language::CSharp => false,
    }
}
