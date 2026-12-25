//! The old config in the new form: `fastgate.toml`, the boundaries and resources beside it and the
//! tables of steps and databases become the small YAML files in `.fastgate/`.
//!
//! The old loader reads the old files, so what is carried over is what was in force. Each converter
//! writes one part into a [`draft::Draft`], and says in a note what it could not carry over.

mod braces;
mod checks;
mod comments;
pub(in crate::config) mod databases;
mod draft;
mod groups;
mod home;
mod languages;
mod last;
mod note;
mod old;
mod own;
mod paths;
mod plan;
mod project;
mod recipes;
mod services;
pub mod steps;
mod strict;
#[cfg(test)]
mod tests;

use crate::config::form::yaml::Map;
use draft::Draft;
use fastgate_base::config_files::OLD_MAIN;
use fastgate_diag::Diagnostic;
use languages::Languages;
pub use note::{Note, NoteKind};
use old::{Before, Old};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The new files of a project, and what could not be carried over.
#[derive(Debug, Clone, PartialEq)]
pub struct NewForm {
    /// Each new file with its text, by its path from the project's main folder.
    pub files: BTreeMap<PathBuf, String>,
    /// The old files that go, from the project's main folder.
    pub old: Vec<PathBuf>,
    /// The old files that a person keeps for this checkout alone.
    own: Vec<PathBuf>,
    /// The new files that take the place of an old one with the same name.
    replaced: BTreeSet<PathBuf>,
    pub notes: Vec<Note>,
    /// The new names of each old target.
    pub names: BTreeMap<String, Vec<String>>,
    /// What the old config did, to compare the new one with. The home has none.
    before: Option<Before>,
}

/// The new form of the old config in `root`, for fastgate `version`. It writes nothing.
pub fn new_form(root: &Path, version: &str) -> Result<NewForm, Vec<Diagnostic>> {
    let old = Old::read(root)?;
    let mut draft = Draft::new(&old);
    convert(&mut draft, version);
    let shared = draft.pages.clone();
    let mut form = finished(draft);
    own::add(&mut form, &shared, root, version);
    form.notes.sort();
    form.notes.dedup();
    Ok(form)
}

/// The new form of the home file in `home`. It writes nothing.
pub fn new_home(home: &Path) -> Result<NewForm, Vec<Diagnostic>> {
    let old = Old::home(home)?;
    let mut draft = Draft::new(&old);
    home::write(&mut draft);
    let mut form = finished(draft);
    // This file says that the computer has moved, so it is there when no setting needs it too.
    let main = form.files.entry(fastgate_base::config_files::MAIN.into());
    main.or_insert_with(|| home::NOTHING.to_owned());
    Ok(form)
}

fn finished(draft: Draft<'_>) -> NewForm {
    let mut files: BTreeMap<PathBuf, String> = BTreeMap::new();
    files.extend(
        draft
            .pages
            .iter()
            .map(|(path, page)| (path.into(), page.text())),
    );
    files.extend(
        draft
            .plain
            .iter()
            .map(|(path, text)| (path.into(), text.clone())),
    );
    let mut notes = draft.notes;
    notes.extend(draft.comments.left().into_iter().map(|left| Note {
        kind: NoteKind::Comment,
        file: Some(left.file),
        line: Some(left.line),
        old: left.text,
        text: "a comment whose setting went, or that stood alone".to_owned(),
    }));
    notes.sort();
    let old = draft.old;
    let there = |file: &&PathBuf| *file != Path::new(paths::IGNORE);
    let (same, gone): (Vec<_>, Vec<_>) = old
        .files
        .keys()
        .filter(there)
        .cloned()
        .partition(|file| files.contains_key(file));
    let kept = |file: &PathBuf| !old.gone.contains(file);
    NewForm {
        files,
        old: gone.into_iter().chain(old.scripts()).collect(),
        own: Vec::new(),
        replaced: same.into_iter().filter(kept).collect(),
        notes,
        names: draft.names,
        before: old.before.clone(),
    }
}

fn convert(draft: &mut Draft<'_>, version: &str) {
    let old = draft.old;
    let plan = plan::plan(old);
    let header = draft.comments.header(Path::new(OLD_MAIN));
    let mut waits = groups::Waits::default();
    recipes::write(draft, &mut waits);
    services::write(draft, &mut waits);
    let mut languages = Languages::default();
    let headers = plan.boundaries.iter().map(|boundary| {
        let file = format!(".fastgate/boundaries/{}.toml", boundary.old);
        draft.comments.header(Path::new(&file))
    });
    let headers: Vec<Vec<String>> = headers.collect();
    let tops = plan
        .boundaries
        .iter()
        .map(|boundary| groups::boundary(draft, &plan, boundary));
    let mut pages: Vec<Map> = tops.collect();
    checks::write(draft, &plan, (&mut pages, &mut languages));
    let checks = groups::write(draft, &plan, &waits, &mut pages, &mut languages);
    project::languages(draft, &mut languages);
    let mut project = project::write(draft, checks, version);
    paths::ignore(draft);
    strict::write(draft, &pages, &mut project);
    draft.page(".fastgate/fastgate.yaml", header, project);
    for (path, map) in languages.pages() {
        draft.page(path, Vec::new(), map);
    }
    for ((boundary, mut page), header) in plan.boundaries.iter().zip(pages).zip(headers) {
        page.sort(&groups::BOUNDARY);
        draft.page(boundary.path(), header, page);
    }
    paths::skips(draft);
    last::write(draft, &plan);
}
