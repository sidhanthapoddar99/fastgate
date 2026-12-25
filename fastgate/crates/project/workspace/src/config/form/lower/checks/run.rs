//! One run of a tool over the code of the boundaries that share it, and the check that it becomes.

use super::projects::Part;
use super::wish::{Kind, Wish};
use super::{paths, unchecked, word_of};
use crate::config::form::facts::Globs;
use crate::config::form::keys::words::Text;
use crate::config::form::lower::Model;
use crate::config::form::lower::groups::first;
use crate::config::form::lower::lane::Lane;
use crate::config::form::lower::out::{Out, placed};
use crate::config::keys::target::Runner;

/// One run of one tool, and whose code it checks.
pub(super) struct Run<'a> {
    pub(super) lanes: Vec<&'a Lane<'a>>,
    /// Extra boundaries whose type check this lint answers for, so they select it without
    /// registering `<lane>.lint` for them.
    covered: Vec<&'a Lane<'a>>,
    pub(super) wish: Wish,
    /// The runs under another name that this one answers for.
    same: Vec<Self>,
}

impl<'a> Run<'a> {
    pub(super) fn new(lane: &'a Lane<'a>, wish: Wish) -> Self {
        Self {
            lanes: vec![lane],
            covered: Vec::new(),
            wish,
            same: Vec::new(),
        }
    }

    /// Stands for an absorbed type check: its boundaries select this lint and its recipes run.
    pub(super) fn cover(&mut self, run: &Self) {
        for lane in run.lanes.iter().chain(&run.covered) {
            if self
                .lanes
                .iter()
                .chain(&self.covered)
                .all(|held| held.name != lane.name)
            {
                self.covered.push(lane);
            }
        }
        let held = &mut self.wish.recipes;
        for recipe in &run.wish.recipes {
            if held.iter().all(|known| known.value != recipe.value) {
                held.push(recipe.clone());
            }
        }
    }

    pub(super) fn join(&mut self, lane: &'a Lane<'a>, wish: Wish) {
        self.wish.paths.extend(wish.paths);
        self.wish.packages.extend(wish.packages);
        self.stand_for(&[lane], (&wish.except, &wish.recipes));
    }

    /// Takes in a run that makes the same call under another name.
    pub(super) fn answer_for(&mut self, run: Run<'a>) {
        self.stand_for(&run.lanes, (&run.wish.except, &run.wish.recipes));
        self.same.push(run);
    }

    /// Checks the code of `lanes` too, without their `except` and after their recipes.
    fn stand_for(&mut self, lanes: &[&'a Lane<'a>], (except, recipes): (&[Text], &[Text])) {
        for lane in lanes {
            // Two roots of one boundary can lead to the same project.
            if self.lanes.iter().all(|held| held.name != lane.name) {
                self.lanes.push(lane);
            }
        }
        self.wish.except.extend_from_slice(except);
        let held = &mut self.wish.recipes;
        for recipe in recipes {
            if held.iter().all(|known| known.value != recipe.value) {
                held.push(recipe.clone());
            }
        }
    }

    /// Whether `other` checks at least the same packages.
    pub(super) fn is_part_of(&self, other: &Self) -> bool {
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
    pub(super) fn answers(&self) -> Vec<Kind> {
        match (self.wish.kind, self.wish.runner) {
            (Kind::Lint, Runner::Clippy) => vec![Kind::Lint, Kind::Typecheck],
            // The gate's lint stands for the format too.
            (Kind::Format, _) => vec![Kind::Lint],
            (kind, _) => vec![kind],
        }
    }

    /// `api.lint` for one boundary, and `lint.<folder>` for several. A name that is taken gets the
    /// folder or the language too. One of several projects of TypeScript stands behind.
    pub(super) fn name(&self, taken: &[String]) -> String {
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

    /// Each boundary finds the check `name` by its own words, such as `api.lint`, and by those of
    /// every run that it answers for.
    pub(super) fn known_as(&self, model: &mut Model<'_>, name: &str) {
        let also = self.wish.also.iter().map(|also| format!("-{also}"));
        let also: String = also.collect();
        for lane in &self.lanes {
            let own = format!("{}.{}{also}", lane.name, self.wish.kind.word());
            model.names.entry(own).or_default().insert(name.to_owned());
        }
        for same in &self.same {
            same.known_as(model, name);
        }
    }

    /// Tells the gate what the check leaves out, also where the lint does the work of a type check.
    pub(super) fn leaves_out(&self, model: &mut Model<'_>) {
        unchecked(model, self.wish.kind, &self.wish.except);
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

    pub(super) fn put(mut self, model: &mut Model<'_>, name: &str) {
        self.packages(model);
        let wish = &self.wish;
        let lane = self.lanes[0];
        let at = &wish.at;
        let mut out = Out::at(at);
        out.word(&["boundary"], at, lane.name);
        out.word(&["runner"], at, wish.runner.name());
        out.word(&["rung"], at, wish.kind.word());
        // A check that several boundaries share stands for each of them.
        let owners: Vec<&Lane<'_>> = self.lanes.iter().chain(&self.covered).copied().collect();
        if owners.len() > 1 {
            let owners: Vec<Text> = owners
                .into_iter()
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
