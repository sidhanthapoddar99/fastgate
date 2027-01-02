//! Whether what moved in one stage of a gate leaves its parts on the same files.

use super::{Ground, Mixture, Stage, Whose, mixed};
use crate::commands::ladder::plan::Inputs;
use crate::frame::spec::Failure;
use crate::runview::Picked;
use crate::selection::readers::Readers;
use fastgate_cache::declared::maker;
use fastgate_cache::files::{Move, Moves};
use fastgate_diag::{Diagnostic, codes::lint};
use fastgate_lint::run::PublicationInputs;
use fastgate_workspace::boundary::is_code;
use fastgate_workspace::config::keys::gate::GateRung;
use fastgate_workspace::select::{Changes, Pattern, Rung};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) struct Judge<'g> {
    pub(super) ground: &'g Ground,
    pub(super) stage: Stage,
    /// Whether programs that fastgate started, and what they started, may have written files since
    /// the look before.
    pub(super) own: bool,
    pub(super) whose: Whose<'g>,
}

/// A file that moved, as the config names it: from the project's folder, or from the checkout's top
/// when it lies outside the project.
pub(super) struct Named<'m> {
    name: String,
    outside: bool,
    file: &'m Move,
    /// Whether Git lists it. Only the units whose `reads` spell it out read one that it does not.
    listed: bool,
}

impl Judge<'_> {
    /// The first mixture that `moves` make, or the files in `unlisted` that Git does not list.
    pub(super) fn mixture(
        &self,
        moves: Option<&Moves>,
        unlisted: &[Move],
    ) -> Result<Option<Mixture>, Failure> {
        // A commit after the tests began changes no file that a part read.
        let staged = moves.filter(|moves| moves.head || moves.staged);
        if let Some(moves) = staged.filter(|_| !self.stage.late()) {
            let what = if moves.head { "HEAD" } else { "Git's index" };
            let loaded = &self.whose.inputs.loaded;
            return Ok(Some(Mixture {
                why: mixed(loaded, what, "the whole run", self.stage).into(),
                rewritten: false,
            }));
        }
        let listed = moves.into_iter().flat_map(|moves| &moves.files);
        let listed = listed.map(|file| self.named(file, true));
        let files = listed.chain(unlisted.iter().map(|file| self.named(file, false)));
        let counts = |named: &Named<'_>| named.file.other || !self.own;
        let mut files: Vec<_> = files.filter(counts).collect();
        // Other bytes say more than another revision, so they are told first.
        files.sort_by_key(|named| !named.file.other);
        if files.is_empty() {
            return Ok(None);
        }
        let readers = self.readers(&files)?;
        self.judged(&files, &readers)
    }

    /// The first of `files` that a part read otherwise than it is now.
    fn judged(&self, files: &[Named<'_>], readers: &Readers) -> Result<Option<Mixture>, Failure> {
        let checks = &self.whose.inputs.loaded.config.checks;
        let mut waiting = Vec::new();
        for named in files {
            let mut units: Vec<_> = readers.of_file(&named.name).collect();
            // One that only follows a target is told after the target itself.
            units.sort_by_key(|unit| checks.contains_key(*unit));
            for unit in units {
                match self.meets(unit, named)? {
                    Meets::Nothing => {}
                    Meets::Another => return Ok(Some(self.found(named, unit))),
                    Meets::Unrun => return Ok(Some(self.found_unrun(named, unit))),
                    Meets::Unless(parts) => waiting.push((named, unit, parts)),
                }
            }
        }
        if waiting.is_empty() {
            return Ok(None);
        }
        let left = self.unanswered(waiting.iter().flat_map(|(_, _, parts)| parts).collect());
        let mut waiting = waiting.iter();
        let first = waiting.find(|(_, _, parts)| parts.iter().any(|part| left.contains(part)));
        Ok(first.map(|(named, unit, _)| self.found(named, unit)))
    }

    fn found(&self, named: &Named<'_>, unit: &str) -> Mixture {
        let loaded = &self.whose.inputs.loaded;
        let (file, reader) = (format!("`{}`", named.name), format!("`{unit}`"));
        let mut why = mixed(loaded, &file, &reader, self.stage);
        if self.stage.late() && self.own && !loaded.config.checks.contains_key(unit) {
            let note = match self
                .parts_for(unit)
                .iter()
                .any(|part| self.ground.reused.contains(part))
            {
                true => "if a check of this run writes this file, name it in the `writes` of the check that makes it".to_owned(),
                false => format!(
                    "if {reader} writes this file itself, name it in the `writes` of that check"
                ),
            };
            why = why.note(note);
        }
        Mixture {
            why: why.into(),
            rewritten: !named.file.other,
        }
    }

    fn found_unrun(&self, named: &Named<'_>, unit: &str) -> Mixture {
        let loaded = &self.whose.inputs.loaded;
        let why = format!(
            "`{}` changed while {}, and this run did not take `{unit}`, which reads it",
            named.name,
            self.stage.said()
        );
        let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
        let mut diag = Diagnostic::error(&lint::INPUT_CHANGED, redactor.apply(&why))
            .note("stop the edits first, because the next run reads every file again");
        if self.own {
            diag = diag.note(
                "if a check of this run writes this file, name it in the `writes` of the check that makes it",
            );
        }
        Mixture {
            why: diag.into(),
            rewritten: false,
        }
    }

    fn named<'m>(&self, file: &'m Move, listed: bool) -> Named<'m> {
        let own = file.path.strip_prefix(&self.whose.inputs.repo.prefix);
        Named {
            name: own.unwrap_or(&file.path).to_owned(),
            outside: own.is_none(),
            file,
            listed,
        }
    }

    /// What the move of a file that `unit` reads means for the gate.
    fn meets(&self, unit: &str, named: &Named<'_>) -> Result<Meets, Failure> {
        let parts = self.parts_for(unit);
        // A spelled-out path is always an input unless the gate makes it; a file matched only by a
        // glob counts as an input only for a part answered by a kept pass in this gate.
        let spelled = self.ground.spelled.by(unit, &named.name);
        let reused = parts.iter().any(|part| self.ground.reused.contains(part));
        let glob_input = reused
            && (self.ground.spelled.by_glob(unit, &named.name)
                || self.declared_read(unit, named)?);
        let input = (spelled || glob_input) && !(self.own && self.made(named)?);
        if !named.listed && !input {
            return Ok(Meets::Nothing);
        }
        if !self.stage.late() && !self.whose.asked.tests_alone() {
            // Another unit joins the gate by such an edit, so what it planned is no more.
            return Ok(
                match self.own && self.read_after_its_recipe(unit, &parts, named)? {
                    true => Meets::Nothing,
                    false => Meets::Another,
                },
            );
        }
        let config = &self.whose.inputs.loaded.config;
        if parts.is_empty() {
            return self.meets_unrun(unit, named, input);
        }
        // A test may leave a report or a log where another part reads, and seldom leaves code there.
        if self.own && named.file.untracked && !is_code(&named.name) && !input {
            return Ok(Meets::Nothing);
        }
        if config.checks.contains_key(unit) {
            // The native tools ended before this stage, so the same bytes are what they read.
            return Ok(match named.file.other {
                true => Meets::Another,
                false => Meets::Nothing,
            });
        }
        if self.own && self.writes([unit], named)? {
            return Ok(Meets::Nothing);
        }
        Ok(Meets::Unless(parts))
    }

    /// Whether a file that moved during a late stage would select `unit`, which did not run in this
    /// gate. Only gates that select by changes can miss a newly selected check.
    fn meets_unrun(&self, unit: &str, named: &Named<'_>, input: bool) -> Result<Meets, Failure> {
        if self.whose.asked.since.is_none() || !named.file.other {
            return Ok(Meets::Nothing);
        }
        let config = &self.whose.inputs.loaded.config;
        let Some(target) = config.model.targets.get(unit) else {
            return Ok(Meets::Nothing);
        };
        if !self.whose.asked.holds(unit, target) {
            return Ok(Meets::Nothing);
        }
        if self.stage == Stage::Tests && target.rung == Rung::Check {
            return Ok(Meets::Nothing);
        }
        if !rung_in_gate(config, target.rung) {
            return Ok(Meets::Nothing);
        }
        if self.own && named.file.untracked && !is_code(&named.name) && !input {
            return Ok(Meets::Nothing);
        }
        if self.own && self.made(named)? {
            return Ok(Meets::Nothing);
        }
        Ok(Meets::Unrun)
    }

    /// Whether `named` matches a glob in `unit`'s own `reads`.
    fn declared_read(&self, unit: &str, named: &Named<'_>) -> Result<bool, Failure> {
        let Some(target) = self.whose.inputs.loaded.config.model.targets.get(unit) else {
            return Ok(false);
        };
        if target.reads.is_empty() {
            return Ok(false);
        }
        Ok(self.within(&target.reads)?(&self.path(named)))
    }

    /// The parts of the gate that do the work of `unit`: itself, or the target that it is a part of.
    fn parts_for(&self, unit: &str) -> BTreeSet<String> {
        let model = &self.whose.inputs.loaded.config.model;
        let is_part = |name: &String| {
            let mut commands = self.ground.commands.iter();
            self.ground.native.contains_key(name)
                || self.ground.ahead.contains(name)
                || commands.any(|picked| picked.targets.contains(name))
        };
        let own = model.run_as(unit).map(str::to_owned);
        own.filter(is_part).collect()
    }

    /// Whether the config says that a command unit or a test of the gate, or a recipe, writes the
    /// file.
    fn made(&self, named: &Named<'_>) -> Result<bool, Failure> {
        let picked = self.ground.commands.iter();
        let parts: BTreeSet<&str> = picked
            .flat_map(|picked| &picked.targets)
            .map(String::as_str)
            .collect();
        self.writes(parts, named)
    }

    /// Whether the config says that one of `units`, or a recipe, writes the file.
    fn writes<'u>(
        &self,
        units: impl IntoIterator<Item = &'u str>,
        named: &Named<'_>,
    ) -> Result<bool, Failure> {
        let leads = self.whose.inputs.loaded.compiled.leads();
        let globs: Vec<_> = units
            .into_iter()
            .filter_map(|unit| leads.to(unit))
            .flat_map(|led| led.rewrites.clone())
            .collect();
        Ok(self.within(&globs)?(&self.path(named)) || self.comes_from_a_recipe(named)?)
    }

    /// Whether a path is one that `globs` name from the project's folder.
    pub(super) fn within(
        &self,
        globs: &[Pattern],
    ) -> Result<impl Fn(&Path) -> bool + use<>, Failure> {
        let root = &self.whose.inputs.loaded.root;
        maker(root, globs).map_err(|why| super::unseen(&why.0))
    }

    pub(super) fn path(&self, named: &Named<'_>) -> PathBuf {
        match named.outside {
            true => self.whose.inputs.repo.top.join(&named.name),
            false => self.whose.inputs.loaded.root.join(&named.name),
        }
    }

    /// Those of `parts` that no stored pass answers for the files as they are now.
    fn unanswered(&self, parts: BTreeSet<&String>) -> BTreeSet<String> {
        let picks = self.ground.commands.iter().map(|picked| {
            let asked = picked.targets.iter().filter(|name| parts.contains(name));
            Picked {
                targets: asked.cloned().collect(),
                ..picked.clone()
            }
        });
        let picks = picks.filter(|picked| !picked.targets.is_empty());
        picks
            .flat_map(|picked| (self.whose.unanswered)(&picked))
            .collect()
    }

    fn readers(&self, files: &[Named<'_>]) -> Result<Readers, Failure> {
        let listed: Vec<_> = files.iter().filter(|named| named.listed).collect();
        let mut readers = self.readers_of_listed(&listed)?;
        readers.retain(|unit| self.may_join(unit));
        for named in files.iter().filter(|named| named.file.untracked) {
            let spelled = self.ground.spelled.readers(&named.name);
            for unit in spelled.filter(|unit| self.may_join(unit)) {
                readers.add(unit, named.name.clone());
            }
        }
        Ok(readers)
    }

    /// Whether `unit` is a part of the gate, or would be with another change.
    fn may_join(&self, unit: &str) -> bool {
        let target = &self.whose.inputs.loaded.config.model.targets[unit];
        self.whose.asked.holds(unit, target) || !self.parts_for(unit).is_empty()
    }

    fn readers_of_listed(&self, files: &[&Named<'_>]) -> Result<Readers, Failure> {
        if files.is_empty() {
            return Ok(Readers::default());
        }
        let (loaded, repo) = (&self.whose.inputs.loaded, &self.whose.inputs.repo);
        let names = |outside: bool| {
            let files = files.iter().filter(move |named| named.outside == outside);
            files.map(|named| named.name.clone())
        };
        let untracked = files.iter().filter(|named| named.file.untracked);
        let changes = Changes {
            paths: names(false).collect(),
            outside: names(true).collect(),
            untracked: untracked.map(|named| named.name.clone()).collect(),
            content_only: Default::default(),
        };
        let mut readers = Readers::of(loaded, repo, &changes)?;
        let checks = &loaded.config.checks;
        if self.stage.late() || self.whose.asked.tests_alone() {
            // A rule or a name that a native unit follows runs it again, and says not that it read
            // the file.
            readers.retain(|unit| !checks.contains_key(unit));
        }
        for named in files.iter().filter(|named| named.file.relinked) {
            // It may lead a reader to anything.
            for unit in loaded.config.model.targets.keys() {
                readers.add(unit, named.name.clone());
            }
        }
        self.native_readers(files, &mut readers)?;
        Ok(readers)
    }

    /// Adds the native units whose verdict rests on one of `files`, or whose config says so.
    fn native_readers(&self, files: &[&Named<'_>], readers: &mut Readers) -> Result<(), Failure> {
        let loaded = &self.whose.inputs.loaded;
        let names: Vec<_> = files.iter().map(|named| self.word(named)).collect();
        let asked: Vec<_> = names.iter().map(String::as_str).collect();
        let targets = &loaded.config.model.targets;
        let picked = |name: &str| self.whose.asked.holds(name, &targets[name]);
        for (unit, path) in rests(self.whose.inputs, &self.ground.native, &asked, picked)? {
            let file = names.iter().zip(files).find(|(name, _)| *name == path);
            if let Some((_, file)) = file {
                readers.add(unit, file.name.clone());
            }
        }
        for unit in loaded.config.checks.keys().filter(|name| picked(name)) {
            let leads = loaded.compiled.leads().to(unit);
            let named: Vec<_> = leads
                .into_iter()
                .flat_map(|led| led.reads.clone())
                .collect();
            let declared = self.within(&named)?;
            for file in files.iter().filter(|file| declared(&self.path(file))) {
                readers.add(unit, file.name.clone());
            }
        }
        Ok(())
    }

    /// The file as a native check names it: from the project's folder, or whole.
    fn word(&self, named: &Named<'_>) -> String {
        match named.outside {
            true => self.path(named).display().to_string(),
            false => named.name.clone(),
        }
    }
}

/// Each native unit that `asked` accepts with each of `paths`, as the checks name them, that its
/// verdict rests on. `watched` has the names that a unit watched when it ran.
pub(super) fn rests<'c, 'p>(
    inputs: &'c Inputs,
    watched: &BTreeMap<String, BTreeSet<String>>,
    paths: &[&'p str],
    asked: impl Fn(&str) -> bool,
) -> Result<Vec<(&'c str, &'p str)>, Failure> {
    let present = inputs.repo.first_files()?;
    let look = PublicationInputs::new(&inputs.loaded.root, &present);
    let mut found = Vec::new();
    for (name, check) in &inputs.loaded.config.checks {
        if asked(name) {
            let rests = look.rests_on(&check.unit, paths, watched.get(name));
            // One whose inputs cannot be told may read any file.
            let rests = rests.unwrap_or_else(|_| paths.to_vec());
            found.extend(rests.into_iter().map(|path| (name.as_str(), path)));
        }
    }
    Ok(found)
}

fn rung_in_gate(config: &fastgate_workspace::config::Config, rung: Rung) -> bool {
    match rung {
        Rung::Lint | Rung::Format => !config.gate_without.contains(&GateRung::Lint),
        Rung::Typecheck => !config.gate_without.contains(&GateRung::Typecheck),
        Rung::Test | Rung::Check => true,
    }
}

enum Meets {
    /// No part read the file, or what it read is there still.
    Nothing,
    /// Another state of the checkout than a part stood on.
    Another,
    /// A file changed that would select a check this gate did not run.
    Unrun,
    /// The same, unless these parts have a stored pass for the files as they are now.
    Unless(BTreeSet<String>),
}
