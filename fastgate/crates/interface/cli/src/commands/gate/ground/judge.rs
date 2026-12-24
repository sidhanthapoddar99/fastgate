//! Whether what moved in one stage of a gate leaves its parts on the same files.

use super::{Ground, Mixture, Stage, Whose, mixed};
use crate::commands::gate::plan::Inputs;
use crate::frame::spec::Failure;
use crate::runview::Picked;
use crate::selection::readers::Readers;
use fastgate_cache::declared::maker;
use fastgate_cache::files::{Move, Moves};
use fastgate_lint::run::PublicationInputs;
use fastgate_workspace::boundary::is_code;
use fastgate_workspace::select::{Changes, Pattern, SelectionKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) struct Judge<'g> {
    pub(super) ground: &'g Ground,
    pub(super) stage: Stage,
    /// Whether commands of the project ran since the look before.
    pub(super) own: bool,
    pub(super) whose: Whose<'g>,
}

/// A file that moved, as the config names it: from the project's folder, or from the checkout's top
/// when it lies outside the project.
struct Named<'m> {
    name: String,
    outside: bool,
    file: &'m Move,
}

impl Judge<'_> {
    pub(super) fn mixture(&self, moves: &Moves) -> Result<Option<Mixture>, Failure> {
        // A commit after the tests began changes no file that a part read.
        if !self.stage.late() && (moves.head || moves.staged) {
            let what = if moves.head { "HEAD" } else { "Git's index" };
            let loaded = &self.whose.inputs.loaded;
            return Ok(Some(Mixture {
                why: mixed(loaded, what, "the whole gate", self.stage).into(),
                rewritten: false,
            }));
        }
        let counts = |file: &&Move| file.other || !self.own;
        let mut files: Vec<_> = moves.files.iter().filter(counts).collect();
        // Other bytes say more than another revision, so they are told first.
        files.sort_by_key(|file| !file.other);
        let files: Vec<_> = files.into_iter().map(|file| self.named(file)).collect();
        if files.is_empty() {
            return Ok(None);
        }
        // Whoever asks from here on asks for the files as they are now.
        self.whose.inputs.repo.list_now()?;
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
            why = why.note(format!(
                "if {reader} writes this file itself, name it in that target's `rewrites`"
            ));
        }
        Mixture {
            why: why.into(),
            rewritten: !named.file.other,
        }
    }

    fn named<'m>(&self, file: &'m Move) -> Named<'m> {
        let own = file.path.strip_prefix(&self.whose.inputs.repo.prefix);
        Named {
            name: own.unwrap_or(&file.path).to_owned(),
            outside: own.is_none(),
            file,
        }
    }

    /// What the move of a file that `unit` reads means for the gate.
    fn meets(&self, unit: &str, named: &Named<'_>) -> Result<Meets, Failure> {
        let parts = self.parts_for(unit);
        if !self.stage.late() && !self.whose.mode.test_only() {
            // Another unit joins the gate by such an edit, so what it planned is no more.
            return Ok(Meets::Another);
        }
        let config = &self.whose.inputs.loaded.config;
        if parts.is_empty() {
            return Ok(Meets::Nothing);
        }
        // A test may leave a report or a log where another part reads, and seldom leaves code there.
        if self.own && named.file.untracked && !is_code(&named.name) {
            return Ok(Meets::Nothing);
        }
        if config.checks.contains_key(unit) {
            // The native tools ended before this stage, so the same bytes are what they read.
            return Ok(match named.file.other {
                true => Meets::Another,
                false => Meets::Nothing,
            });
        }
        if self.own && self.writes(unit, &parts, named)? {
            return Ok(Meets::Nothing);
        }
        Ok(Meets::Unless(parts))
    }

    /// The parts of the gate that do the work of `unit`: itself, the target that it is a part of,
    /// or one that covers it.
    fn parts_for(&self, unit: &str) -> BTreeSet<String> {
        let model = &self.whose.inputs.loaded.config.model;
        let is_part = |name: &String| {
            let mut commands = self.ground.commands.iter();
            self.ground.native.contains_key(name)
                || commands.any(|picked| picked.targets.contains(name))
        };
        let (mut known, mut next) = (BTreeSet::new(), vec![unit.to_owned()]);
        while let Some(name) = next.pop() {
            if known.contains(&name) {
                continue;
            }
            next.extend(model.run_as(&name).map(str::to_owned));
            let target = model.targets.get(&name);
            let covers = target.into_iter().flat_map(|target| &target.covered_by);
            next.extend(covers.map(|by| by.name.clone()));
            known.insert(name);
        }
        known.retain(|name| is_part(name));
        known
    }

    /// Whether the config says that `unit`, or a step before one of its `parts`, writes the file.
    fn writes(
        &self,
        unit: &str,
        parts: &BTreeSet<String>,
        named: &Named<'_>,
    ) -> Result<bool, Failure> {
        let loaded = &self.whose.inputs.loaded;
        let leads = loaded.compiled.leads().to(unit);
        let mut globs: Vec<_> = leads
            .into_iter()
            .flat_map(|led| led.rewrites.clone())
            .collect();
        for step in parts
            .iter()
            .flat_map(|part| loaded.config.graph.steps(part))
        {
            let step = loaded.config.steps.get(&step);
            let outputs = step.into_iter().flat_map(|step| &step.outputs);
            globs.extend(outputs.map(|path| Pattern {
                glob: path.glob.clone(),
                source: path.source.clone(),
            }));
        }
        Ok(self.within(&globs)?(&self.path(named)))
    }

    /// Whether a path is one that `globs` name from the project's folder.
    fn within(&self, globs: &[Pattern]) -> Result<impl Fn(&Path) -> bool + use<>, Failure> {
        let root = &self.whose.inputs.loaded.root;
        maker(root, globs).map_err(|why| super::unseen(&why.0))
    }

    fn path(&self, named: &Named<'_>) -> PathBuf {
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
        };
        let mut readers = Readers::of(loaded, repo, &changes)?;
        let checks = &loaded.config.checks;
        if self.stage.late() || self.whose.mode.test_only() {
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
    fn native_readers(&self, files: &[Named<'_>], readers: &mut Readers) -> Result<(), Failure> {
        let loaded = &self.whose.inputs.loaded;
        let names: Vec<_> = files.iter().map(|named| self.word(named)).collect();
        let asked: Vec<_> = names.iter().map(String::as_str).collect();
        let picked =
            |name: &str| loaded.config.model.targets[name].selection != SelectionKind::OptIn;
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

enum Meets {
    /// No part read the file, or what it read is there still.
    Nothing,
    /// Another state of the checkout than a part stood on.
    Another,
    /// The same, unless these parts have a stored pass for the files as they are now.
    Unless(BTreeSet<String>),
}
