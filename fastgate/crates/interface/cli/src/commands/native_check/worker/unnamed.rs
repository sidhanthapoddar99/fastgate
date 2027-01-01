//! A type check whose tool read a file that a recipe makes, where the check does not name the
//! recipe. Nothing brings that file up to date before the check, so the result can be one over an
//! old file.

use fastgate_base::path::lexical;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::lint::BAD_UNIT;
use fastgate_diag::findings::finding::{Finding, slashed};
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_reuse::compiled::CompiledInputs;
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::chosen::{Chosen, taken};
use fastgate_workspace::select::{Pattern, Rung};
use std::path::{Path, PathBuf};

/// The recipes of a project, each with what it makes.
pub(super) struct Makers<'a> {
    loaded: &'a Loaded,
    all: Vec<Maker<'a>>,
}

struct Maker<'a> {
    name: &'a str,
    writes: &'a [Pattern],
    made: Chosen,
}

impl<'a> Makers<'a> {
    pub(super) fn of(loaded: &'a Loaded) -> Self {
        // A project with a bad glob does not load.
        let mut faults = Vec::new();
        let blocks = loaded.config.recipes.blocks.iter();
        let all = blocks.filter_map(|(name, block)| {
            Some(Maker {
                name,
                writes: &block.writes,
                made: Chosen::new(&block.writes, name, &mut faults)?,
            })
        });
        let all = all.collect();
        Self { loaded, all }
    }

    /// `unit` as it ended, or without a result when its tool or its `build` read a file of a recipe
    /// that it does not name.
    pub(super) fn judged(&self, unit: UnitResult, build: Option<&CompiledInputs>) -> UnitResult {
        if self.all.is_empty() || !self.checks_types(&unit) {
            return unit;
        }
        let built = build.into_iter().flat_map(|build| {
            let named = build.files.keys();
            named.filter(|path| !build.by_default.contains(*path))
        });
        let said = unit.input_witness().iter().map(Path::new);
        let read = said.chain(built.map(PathBuf::as_path));
        let read: Vec<String> = read.filter_map(|path| self.name(path)).collect();
        let found = self.beside(unit.name()).find_map(|maker| {
            // A tool also names the places where it found nothing.
            let there = |path: &&String| self.loaded.root.join(path).is_file();
            let mut made = read.iter().filter(|path| maker.made.holds(path));
            let file = made.find(there)?;
            Some(line(unit.name(), "reads", file, maker.name))
        });
        match found {
            Some(why) => unit.not_run(Diagnostic::error(&BAD_UNIT, why)),
            None => unit,
        }
    }

    /// What to add where the type check `unit` is red because it lacks a file that a recipe makes.
    pub(super) fn lacking(&self, unit: &UnitResult) -> Option<Diagnostic> {
        if unit.status() != Status::Failed || !self.checks_types(unit) {
            return None;
        }
        self.beside(unit.name()).find_map(|maker| {
            let mut findings = unit.findings().iter();
            let file = findings.find_map(|found| self.lacked(maker, found))?;
            let why = line(unit.name(), "lacks", &file, maker.name);
            Some(Diagnostic::warning(&BAD_UNIT, why).of_check(unit.name()))
        })
    }

    /// Clippy's lint checks the types on its way.
    fn checks_types(&self, unit: &UnitResult) -> bool {
        let check = self.loaded.project.target.get(unit.name());
        let types = check.is_some_and(|check| check.value.rung == Rung::Typecheck);
        types || unit.tool() == Tool::Clippy.name()
    }

    /// The recipes that `unit` does not wait for.
    fn beside(&self, unit: &str) -> impl Iterator<Item = &Maker<'a>> {
        let needed = self.loaded.config.recipes.needed([unit]);
        let all = self.all.iter();
        all.filter(move |maker| !needed.contains(maker.name))
    }

    /// The name of `path` in the project.
    fn name(&self, path: &Path) -> Option<String> {
        let path = lexical(&self.loaded.root.join(path));
        let name = path.strip_prefix(&self.loaded.root).ok()?;
        Some(slashed(name)).filter(|name| !name.is_empty())
    }

    /// The file of `maker` that is not there and that the message of `found` names in quotes, such as
    /// `'./types'`. A module goes by its name without an ending, and in Python with dots.
    fn lacked(&self, maker: &Maker<'_>, found: &Finding) -> Option<String> {
        let file = found
            .file
            .as_deref()
            .filter(|file| !maker.made.holds(file))?;
        let folder = Path::new(file).parent()?;
        let words = found.message.split(['\'', '"', '`']);
        let mut words = words.filter(|word| !word.is_empty() && !word.contains(' '));
        words.find_map(|word| {
            let dotted = word.replace('.', "/");
            let places = [folder.join(word), word.into(), dotted.into()];
            let places = places.iter().filter_map(|place| self.name(place));
            let mut names = places.flat_map(|place| ended(&place, maker.writes));
            names.find(|name| maker.made.holds(name) && !self.loaded.root.join(name).exists())
        })
    }
}

fn line(unit: &str, does: &str, file: &str, recipe: &str) -> String {
    format!(
        "`{unit}` {does} {file}, which the recipe `{recipe}` makes. Add `recipes: [{recipe}]` \
         under `typecheck`"
    )
}

/// `place` as it is, and with the ending of each file that `writes` names.
fn ended(place: &str, writes: &[Pattern]) -> Vec<String> {
    let endings = taken(writes).filter_map(|write| Path::new(&write.glob).extension());
    let endings = endings.filter_map(|ending| ending.to_str());
    let named = endings.flat_map(|ending| {
        let other = Path::new(place).with_extension(ending);
        [format!("{place}.{ending}"), slashed(&other)]
    });
    std::iter::once(place.to_owned()).chain(named).collect()
}
