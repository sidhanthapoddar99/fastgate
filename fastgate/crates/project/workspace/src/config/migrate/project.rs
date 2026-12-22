//! The layout step on a project's disk: which old files there are, what the new ones would
//! replace, and the writes that make and remove files.

use super::databases;
use super::layout::{self, Old, OnDisk, Role};
use super::{Planned, read_err, read_regular_file, shown_path, unreadable};
use crate::config::build::database::db_section_faults;
use crate::config::de::{Sink, read};
use crate::config::keys::database::DbSection;
use crate::config::keys::global::GLOBAL_FILE;
use crate::config::load::folder::{PROJECT_FOLDER, Part};
use crate::config::load::{LOCAL_FILE, boundary_file, old_layout};
use crate::config::tree::toml_doc;
use fastgate_diag::{Diagnostic, Location, codes};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The files of `.fastgate/targets/`, which no load reads any more.
pub(super) fn old_targets(root: &Path) -> Result<Vec<PathBuf>, Vec<Diagnostic>> {
    let files = entries(&root.join(old_layout::TARGETS))?;
    let toml = |file: &PathBuf| file.extension().is_some_and(|end| end == "toml") && file.is_file();
    Ok(files.into_iter().filter(toml).collect())
}

/// Each boundary folder's settings file.
fn old_settings(root: &Path) -> Result<Vec<PathBuf>, Vec<Diagnostic>> {
    let folders = entries(&root.join(boundary_file::FOLDER))?;
    let files = folders.into_iter().filter(|folder| folder.is_dir());
    let files = files.map(|folder| folder.join(old_layout::SETTINGS));
    Ok(files.filter(|file| file.is_file()).collect())
}

/// A folder's entries in order, none when it is not there.
pub(super) fn entries(folder: &Path) -> Result<Vec<PathBuf>, Vec<Diagnostic>> {
    let listing = match std::fs::read_dir(folder) {
        Ok(listing) => listing,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(read_err(folder, &e)),
    };
    let mut out = Vec::new();
    for entry in listing {
        out.push(entry.map_err(|e| read_err(folder, &e))?.path());
    }
    out.sort();
    Ok(out)
}

/// The renames joined with the layout's changes: new files first, then the ones that change, then
/// the ones that go. `in_folder`: the project's `.fastgate/` is its own and not fastgate's home.
pub(super) fn with_layout(
    root: &Path,
    (files, mut renamed): (&[PathBuf], Vec<Planned>),
    in_folder: bool,
    version: Option<&str>,
) -> Result<Vec<Planned>, Vec<Diagnostic>> {
    let mut old = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let shown = shown_path(root, file);
        let part = Part::of(root, &root.join(&shown));
        if shown == Path::new(LOCAL_FILE) || matches!(part, Some(Part::Local | Part::Skips)) {
            continue;
        }
        let role = match shown.parent() {
            _ if index == 0 => Role::Main,
            Some(folder) if folder == Path::new(old_layout::TARGETS) => Role::Targets,
            _ => Role::Include,
        };
        let text = match renamed.iter().find(|item| item.path == *file) {
            Some(item) => item.new_text.clone().unwrap_or_default(),
            None => read_regular_file(file)?,
        };
        old.push((
            file.clone(),
            Old {
                path: shown,
                role,
                text,
            },
        ));
    }
    if in_folder {
        for file in old_settings(root)? {
            let text = read_regular_file(&file)?;
            let path = shown_path(root, &file);
            let role = Role::Settings;
            old.push((file, Old { path, role, text }));
        }
    }
    let project = layout::Project {
        on_disk: &|path| on_disk(root, path),
        version,
    };
    let plain: Vec<Old> = old.iter().map(|(_, old)| plain(old)).collect();
    let changes = layout::convert(&plain, &project).map_err(|why| refused(root, why))?;
    if !changes.is_empty() && !in_folder {
        return Err(in_home(root));
    }
    let (mut made, mut changed, mut gone) = (Vec::new(), Vec::new(), Vec::new());
    for new in changes {
        let label = new.path.display().to_string();
        let Some((path, held)) = old.iter().find(|(_, old)| old.path == new.path) else {
            let path = root.join(&new.path);
            match existing(&path)? {
                Some(text) if Some(&text) == new.text.as_ref() => {}
                Some(_) => return Err(taken(&new.path)),
                None => made.push(Planned::new(path, &label, None, new.text)),
            }
            continue;
        };
        if new.path.is_absolute() {
            return Err(refused(root, outside(&new.path)));
        }
        let at = renamed.iter().position(|item| item.path == *path);
        let first = at
            .map(|at| renamed.remove(at))
            .and_then(|item| item.old_text);
        let first = match first {
            Some(text) => text,
            None => read_regular_file(path)?,
        };
        let text = new.text.map(|text| like(&held.text, text));
        let to = if text.is_some() {
            &mut changed
        } else {
            &mut gone
        };
        to.push(Planned::new(path.clone(), &label, Some(first), text));
    }
    made.extend(renamed);
    made.extend(changed);
    made.extend(gone);
    Ok(made)
}

/// The file as the converter reads it: no byte order mark, and a line feed at each line's end.
fn plain(old: &Old) -> Old {
    let text = old.text.strip_prefix('\u{feff}').unwrap_or(&old.text);
    Old {
        text: text.replace("\r\n", "\n"),
        ..old.clone()
    }
}

/// `text` with the byte order mark and the line ends that the old text has.
pub(super) fn like(old: &str, text: String) -> String {
    let text = match old.contains("\r\n") {
        true => text.replace('\n', "\r\n"),
        false => text,
    };
    match old.starts_with('\u{feff}') {
        true => format!("\u{feff}{text}"),
        false => text,
    }
}

fn on_disk(root: &Path, path: &str) -> OnDisk {
    match std::fs::metadata(root.join(path)) {
        Ok(found) if found.is_dir() => OnDisk::Folder,
        Ok(_) => OnDisk::File,
        Err(_) => OnDisk::Nothing,
    }
}

pub(super) fn existing(path: &Path) -> Result<Option<String>, Vec<Diagnostic>> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => read_regular_file(path).map(Some),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(read_err(path, &e)),
    }
}

pub(super) fn refused(root: &Path, why: String) -> Vec<Diagnostic> {
    let why = format!("the project was not converted, and nothing was written: {why}");
    let diag = Diagnostic::error(&codes::config::OLD_LAYOUT, why);
    vec![
        diag.at(Location::file(root))
            .next("fastgate help config-files"),
    ]
}

fn outside(path: &Path) -> String {
    format!(
        "{} lies outside the project and holds boundaries, targets or an ignore list; move them \
         into the project's own files first",
        path.display()
    )
}

/// The old files define something that a file of today's layout already holds differently.
pub(super) fn taken(path: &Path) -> Vec<Diagnostic> {
    let what = match boundary_file::name_of(path) {
        Some(name) => format!("boundary `{name}`"),
        None => "the ignore list".to_owned(),
    };
    let why = format!(
        "{what} is defined twice: in the old layout and in `{}`, and the two differ; keep one and \
         rerun `fastgate config migrate`",
        path.display()
    );
    vec![Diagnostic::error(&codes::config::BOUNDARY_FILE, why).at(Location::file(path))]
}

/// The file to make is still not there.
pub(super) fn still_free(path: &Path) -> Result<(), Vec<Diagnostic>> {
    match existing(path)? {
        None => Ok(()),
        Some(_) => Err(unreadable(format!(
            "{} appeared while migrating; nothing was written; rerun `fastgate config migrate`",
            path.display()
        ))),
    }
}

pub(super) fn folder_for(path: &Path) -> Result<(), Vec<Diagnostic>> {
    let Some(folder) = path.parent() else {
        return Ok(());
    };
    std::fs::create_dir_all(folder)
        .map_err(|e| unreadable(format!("could not make {}: {e}", folder.display())))
}

/// Removes an old file, and its folder when nothing else is in it.
pub(super) fn remove(path: &Path) -> Result<(), Vec<Diagnostic>> {
    std::fs::remove_file(path)
        .map_err(|e| unreadable(format!("could not remove {}: {e}", path.display())))?;
    if let Some(folder) = path.parent() {
        // A folder with something left in it stays, and a load then names what that is.
        let _ = std::fs::remove_dir(folder);
    }
    Ok(())
}

/// The project's `.fastgate/` is fastgate's own home.
fn in_home(root: &Path) -> Vec<Diagnostic> {
    let why = format!(
        "{PROJECT_FOLDER} here is fastgate's own home, which holds no project's files; move the project into a folder of its own"
    );
    refused(root, why)
}

/// Every `[database.<name>]` of a project in today's layout as resource files, as a plan only.
pub(super) fn databases(
    root: &Path,
    files: &[PathBuf],
    home: Option<&Path>,
    in_folder: bool,
) -> Result<Vec<Planned>, Vec<Diagnostic>> {
    let mut old = Vec::new();
    let boundaries = entries(&root.join(boundary_file::FOLDER))?;
    let boundaries = boundaries
        .into_iter()
        .filter(|file| Part::of(root, file) == Some(Part::Boundary));
    for (index, file) in files.iter().cloned().chain(boundaries).enumerate() {
        let path = shown_path(root, &file);
        let role = match Part::of(root, &root.join(&path)) {
            _ if index == 0 => Role::Main,
            Some(Part::Boundary) => Role::Settings,
            _ => Role::Include,
        };
        let text = read_regular_file(&file)?;
        if path == Path::new(LOCAL_FILE) {
            if ["database", "worker-urls-env"]
                .iter()
                .any(|key| text.contains(key))
            {
                let why = format!("{LOCAL_FILE} names a database; take that out first");
                return Err(refused(root, why));
            }
            continue;
        }
        old.push((file, Old { path, role, text }));
    }
    let mut resources = Vec::new();
    let mut folders = vec![root.join(".fastgate/resources")];
    while let Some(folder) = folders.pop() {
        for entry in entries(&folder)? {
            match entry.is_dir() {
                true => folders.push(entry),
                false => resources.push(shown_path(root, &entry)),
            }
        }
    }
    let machine = machine_db(home)?;
    let project = databases::Project {
        db: machine.as_ref(),
        taken: &|name| {
            let named = |file: &&PathBuf| {
                file.extension()
                    .is_some_and(|end| end == "yaml" || end == "yml")
                    && file.file_stem().is_some_and(|stem| stem == name)
            };
            resources
                .iter()
                .find(named)
                .map(|file| file.display().to_string())
        },
    };
    let texts: Vec<Old> = old.iter().map(|(_, old)| plain(old)).collect();
    let changes = databases::convert(&texts, &project).map_err(|why| refused(root, why))?;
    if !changes.is_empty() && !in_folder {
        return Err(in_home(root));
    }
    let mut planned = Vec::new();
    for new in changes {
        let label = new.path.display().to_string();
        match old.iter().find(|(_, old)| old.path == new.path) {
            Some((file, held)) => {
                let text = new.text.map(|text| like(&held.text, text));
                let first = Some(held.text.clone());
                planned.push(Planned::new(file.clone(), &label, first, text));
            }
            None => {
                let path = root.join(&new.path);
                match existing(&path)? {
                    Some(text) if Some(&text) == new.text.as_ref() => {}
                    Some(_) => {
                        let why = format!("{label} is there already and holds something else");
                        return Err(refused(root, why));
                    }
                    None => planned.push(Planned::new(path, &label, None, new.text)),
                }
            }
        }
    }
    Ok(planned)
}

/// This machine's `[db]`, when its global config has one.
fn machine_db(home: Option<&Path>) -> Result<Option<DbSection>, Vec<Diagnostic>> {
    let Some(file) = home.map(|home| home.join(GLOBAL_FILE)) else {
        return Ok(None);
    };
    let Some(text) = existing(&file)? else {
        return Ok(None);
    };
    let tree = toml_doc::parse(&text, &file)?;
    let Some(node) = tree.at(&["db"]) else {
        return Ok(None);
    };
    // Only what a run of this machine would accept may become a project's setting.
    let faults = db_section_faults(node);
    if !faults.is_empty() {
        return Err(faults);
    }
    let sink = Sink::default();
    match read(node, "db", &sink) {
        Some(db) if sink.is_empty() => Ok(Some(db)),
        _ => Err(sink.into_diagnostics()),
    }
}
