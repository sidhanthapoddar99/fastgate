//! `fastgate config migrate`: brings a project's config to today's form in two steps. Old key names
//! become the new tables in place, preserving comments, line endings, BOM, and untouched lines.
//! Then boundaries, targets and the ignore list move from the old layout into files of their own.
//! Both prove their result before any write, refuse read-only, hard-linked, or changed-on-disk
//! files, and write atomically.

mod cursor;
mod databases;
mod diff;
mod emit;
pub mod form;
mod ignore;
mod keys;
mod layout;
mod project;
mod rewrite;
mod rules;
mod scan;
mod texts;
mod verify;

use crate::config::de::{Sink, read};
use crate::config::keys::global::GLOBAL_FILE;
use crate::config::load::folder::{self, Part};
use crate::config::load::include::Patterns;
use crate::config::load::migrate::{RENAMES, normalize_standalone, parts, share};
use crate::config::load::{EXTRA_FILE, Find, LOCAL_FILE, config_text, find};
#[cfg(any(test, feature = "test-project"))]
use crate::config::load::{FASTIGNORE, boundary_file};
use crate::config::tree::{json_doc, toml_doc};
use fastgate_base::fs::atomic::{self, Written};
use fastgate_base::fs::file as fs_file;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Location, codes};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Printed when migrating the global config file.
pub const GLOBAL_COEXISTENCE_NOTE: &str = "an older fastgate on this machine will ignore the new names; keep both, with equal values, while you still use one";

/// Options for [`migrate_project`] and [`migrate_global`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MigrateOptions {
    pub dry_run: bool,
    pub check: bool,
    /// Show each `[database.<name>]` as a resource file, and write nothing.
    pub databases: bool,
    /// The running version, which an older `min-version` becomes when the layout changes, because
    /// an older fastgate cannot read the new one.
    pub version: Option<&'static str>,
}

/// One file that would change, or that was rewritten, made or removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileChange {
    pub path: PathBuf,
    pub diff: String,
    pub written: bool,
}

/// An old key found in `fastgate.extra.json` (which is never rewritten automatically).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExtraOldKey {
    pub file: PathBuf,
    pub old_key: String,
    /// `None` for a key that nothing took the place of.
    pub new_key: Option<String>,
}

/// Result of a migration run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrateReport {
    pub files: Vec<FileChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_json_old_keys: Vec<ExtraOldKey>,
    /// The test targets that lose a limit above one thread. A service that one of them starts needs
    /// room for all of its workers.
    pub unbounded_targets: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub global_note: Option<&'static str>,
    /// One for each file that was written, but may not survive a power cut.
    #[serde(skip)]
    pub warnings: Vec<Diagnostic>,
}

impl MigrateReport {
    pub fn has_changes(&self) -> bool {
        !self.files.is_empty()
    }
}

/// Migrates the project file, its includes, the files of its `.fastgate/` folder and
/// `fastgate.local.toml`, reporting any old keys found in `fastgate.extra.json` without rewriting
/// that JSON file. `home` is fastgate's own home, which is never a project's folder.
///
/// The new files are written first and the old ones removed last, so a migration that stops in
/// between leaves nothing lost: fastgate refuses the half, and a second run finishes it.
pub fn migrate_project(
    which: &Find,
    home: Option<&Path>,
    user_home: Option<&Path>,
    opts: MigrateOptions,
) -> Result<MigrateReport, Vec<Diagnostic>> {
    let (root, project_file) = find(which).map_err(|d| vec![*d])?;
    let targets = collect_project_files(&root, &project_file, (home, user_home))?;
    let extra_json_old_keys = inspect_extra_json(&root, &project_file.with_file_name(EXTRA_FILE))?;
    let renamed = plan_renames(&targets, &root, false)?;
    let folder = !folder::is_home(&root, home, user_home);
    if opts.databases {
        return preview_databases(&root, (&targets, renamed), home, folder);
    }
    let mut planned = project::with_layout(&root, (&targets, renamed), folder, opts.version)?;
    let unbounded_targets = keys::numbers::plan(&root, &targets, &mut planned, folder)?;
    let planned = ignore::plan(&root, &targets, planned, folder, opts.version)?;
    let (files, warnings) = apply(planned, opts, |_| {})?;
    Ok(MigrateReport {
        files,
        extra_json_old_keys,
        unbounded_targets,
        global_note: None,
        warnings,
    })
}

/// How every `[database.<name>]` would look as a resource file. It writes nothing, because this
/// fastgate still runs a database from its table.
fn preview_databases(
    root: &Path,
    (targets, renamed): (&[PathBuf], Vec<Planned>),
    home: Option<&Path>,
    in_folder: bool,
) -> Result<MigrateReport, Vec<Diagnostic>> {
    let older = !renamed.is_empty()
        || !project::with_layout(root, (targets, renamed), in_folder, None)?.is_empty();
    if older {
        let why = "it still has an older layout or old keys; run `fastgate config migrate` first";
        return Err(project::refused(root, why.to_owned()));
    }
    let planned = project::databases(root, targets, home, in_folder)?;
    let preview = MigrateOptions {
        dry_run: true,
        ..MigrateOptions::default()
    };
    let (files, warnings) = apply(planned, preview, |_| {})?;
    Ok(MigrateReport {
        files,
        extra_json_old_keys: Vec::new(),
        unbounded_targets: Vec::new(),
        global_note: None,
        warnings,
    })
}

/// Migrates the global `fastgate.toml` inside `dir` (if present).
pub fn migrate_global(dir: &Path, opts: MigrateOptions) -> Result<MigrateReport, Vec<Diagnostic>> {
    let file = dir.join(GLOBAL_FILE);
    let exists = match fs::symlink_metadata(&file) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(read_err(&file, &e)),
    };
    let (files, warnings) = if exists {
        let target = resolve_editable_path(&file)?;
        run_migration(&[target], dir, true, opts, |_| {})?
    } else {
        Default::default()
    };
    Ok(MigrateReport {
        files,
        extra_json_old_keys: Vec::new(),
        unbounded_targets: Vec::new(),
        global_note: Some(GLOBAL_COEXISTENCE_NOTE),
        warnings,
    })
}

/// Converts a test's project in place, so a test may write its whole config in one file. Old key
/// names stay as the test wrote them. A project that cannot be converted stays as it is, for the
/// loader to refuse.
#[cfg(any(test, feature = "test-project"))]
pub fn convert_test_project(project_file: &Path) -> Result<(), Vec<Diagnostic>> {
    let (root, project_file) = find(&Find::File(project_file.to_owned())).map_err(|d| vec![*d])?;
    let (mut files, _) = project_files(&root, &project_file, (None, None))?;
    // A test may name a missing include or write a broken one, for the loader to refuse.
    files.retain(|file| {
        let text = fs::read_to_string(file);
        text.is_ok_and(|text| text.parse::<toml_edit::DocumentMut>().is_ok())
    });
    let planned = project::with_layout(&root, (&files, Vec::new()), true, None)?;
    for item in planned {
        project::folder_for(&item.path)?;
        match item.new_text {
            Some(text) => fs::write(&item.path, text).map_err(|e| read_err(&item.path, &e))?,
            None => project::remove(&item.path)?,
        }
    }
    Ok(())
}

/// Writes a test project's `fastgate.toml`, whose text may hold the whole config. The boundary
/// files and the ignore list that an earlier call made go first.
#[cfg(any(test, feature = "test-project"))]
pub fn write_test_project(file: impl AsRef<Path>, text: impl AsRef<[u8]>) -> std::io::Result<()> {
    let (file, text) = (file.as_ref(), text.as_ref());
    let table = std::str::from_utf8(text)
        .ok()
        .and_then(|text| toml::from_str(text).ok());
    let table: toml::Table = table.unwrap_or_default();
    let whole = ["boundary", "target", "ignore"]
        .iter()
        .any(|key| table.contains_key(*key));
    if whole {
        let root = file.parent().unwrap_or(Path::new(""));
        let _ = fs::remove_dir_all(root.join(boundary_file::FOLDER));
        let _ = fs::remove_file(root.join(FASTIGNORE));
    }
    fs::write(file, text)?;
    if whole {
        let _ = convert_test_project(file);
    }
    Ok(())
}

fn collect_project_files(
    root: &Path,
    project_file: &Path,
    homes: (Option<&Path>, Option<&Path>),
) -> Result<Vec<PathBuf>, Vec<Diagnostic>> {
    let (files, diags) = project_files(root, project_file, homes)?;
    let errors: Vec<_> = diags
        .into_iter()
        .filter(|d| d.severity == fastgate_diag::Severity::Error)
        .collect();
    if errors.is_empty() {
        Ok(files)
    } else {
        Err(errors)
    }
}

/// The project's files in the order fastgate merges them, and what the include globs report.
fn project_files(
    root: &Path,
    project_file: &Path,
    (home, user_home): (Option<&Path>, Option<&Path>),
) -> Result<(Vec<PathBuf>, Vec<Diagnostic>), Vec<Diagnostic>> {
    let main_target = resolve_editable_path(project_file)?;
    let raw = read_regular_file(&main_target)?;
    let shown = shown_path(root, &main_target);
    let (mut tree, parse_faults) = toml_doc::parse_partial(&raw, &shown)?;
    if !parse_faults.is_empty() {
        return Err(parse_faults);
    }
    let _ = normalize_standalone(&mut tree, false);
    let globs = Patterns {
        named: tree
            .at(&["general", "include"])
            .and_then(|n| read(n, "general.include", &Sink::default()))
            .unwrap_or_default(),
        folder: folder::globs(root, home, user_home),
    };
    let (includes, diags, _) =
        crate::config::load::include::resolve(root, project_file, &globs, user_home);
    let mut raw_paths = vec![main_target];
    // The files of today's layout have no old keys, and the ignore list is no TOML.
    let today = |file: &PathBuf| {
        matches!(
            Part::of(root, file),
            Some(Part::Boundary | Part::Resource | Part::Ignored)
        )
    };
    let mut parts: Vec<PathBuf> = includes.into_iter().filter(|file| !today(file)).collect();
    if !folder::is_home(root, home, user_home) {
        parts.extend(project::old_targets(root)?);
    }
    // fastgate merged the parts in this order.
    parts.sort();
    for inc in parts {
        raw_paths.push(resolve_editable_path(&inc)?);
    }
    let local = project_file.with_file_name(LOCAL_FILE);
    if fs::symlink_metadata(&local).is_ok() {
        raw_paths.push(resolve_editable_path(&local)?);
    }
    Ok((dedupe_by_file_id(raw_paths)?, diags))
}

fn dedupe_by_file_id(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, Vec<Diagnostic>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let id = fs_file::id_following(&path).map_err(|e| read_err(&path, &e))?;
        if seen.insert(id) {
            out.push(path);
        }
    }
    Ok(out)
}

/// What changed, and a warning for each file whose write may not survive a power cut.
type Changes = (Vec<FileChange>, Vec<Diagnostic>);

/// One file's change: a file with no old text is made, and one with no new text is removed.
struct Planned {
    path: PathBuf,
    old_text: Option<String>,
    new_text: Option<String>,
    diff: String,
}

impl Planned {
    fn new(path: PathBuf, label: &str, old: Option<String>, new: Option<String>) -> Self {
        let text = |text: &Option<String>| text.clone().unwrap_or_default();
        let diff = diff::unified(label, &text(&old), &text(&new));
        Self {
            path,
            old_text: old,
            new_text: new,
            diff,
        }
    }
}

fn run_migration(
    paths: &[PathBuf],
    root: &Path,
    is_global: bool,
    opts: MigrateOptions,
    before_write: impl FnOnce(&[PathBuf]),
) -> Result<Changes, Vec<Diagnostic>> {
    apply(plan_renames(paths, root, is_global)?, opts, before_write)
}

/// Each file whose key names are old, with its new text.
fn plan_renames(
    paths: &[PathBuf],
    root: &Path,
    is_global: bool,
) -> Result<Vec<Planned>, Vec<Diagnostic>> {
    let mut planned = Vec::new();
    let mut faults = Vec::new();
    for path in paths {
        match plan_one(path, root, is_global) {
            Ok(Some(item)) => planned.push(item),
            Ok(None) => {}
            Err(d) => faults.extend(d),
        }
    }
    match faults.is_empty() {
        true => Ok(planned),
        false => Err(faults),
    }
}

/// Writes the plan, or only shows it.
fn apply(
    planned: Vec<Planned>,
    opts: MigrateOptions,
    before_write: impl FnOnce(&[PathBuf]),
) -> Result<Changes, Vec<Diagnostic>> {
    if opts.dry_run || opts.check {
        let changes = planned
            .into_iter()
            .map(|p| FileChange {
                path: p.path,
                diff: p.diff,
                written: false,
            })
            .collect();
        return Ok((changes, Vec::new()));
    }
    let write_paths: Vec<PathBuf> = planned.iter().map(|p| p.path.clone()).collect();
    before_write(&write_paths);
    write_planned_with(planned, atomic_write)
}

fn plan_one(path: &Path, root: &Path, is_global: bool) -> Result<Option<Planned>, Vec<Diagnostic>> {
    let target = resolve_editable_path(path)?;
    let old_text = read_regular_file(&target)?;
    let shown = shown_path(root, &target);
    let label = shown.display().to_string();
    let switched = if is_global {
        keys::old_builds::without_switch(&old_text, &label)?
    } else {
        None
    };
    let from = switched.as_deref().unwrap_or(&old_text);
    let shared = keys::share::without_share(from, &label)?;
    let from = shared.as_deref().unwrap_or(from);
    let mut new_text = rewrite::rewrite_toml(from, is_global, &label)?;
    if new_text != from {
        verify::verify_migration(from, &new_text, is_global, &shown)?;
    }
    // A project's numbers go once its files are the ones of today's layout.
    if is_global {
        new_text = keys::numbers::of_the_machine(&new_text, &shown)?.unwrap_or(new_text);
    }
    if new_text == old_text {
        return Ok(None);
    }
    Ok(Some(Planned::new(
        target,
        &label,
        Some(old_text),
        Some(new_text),
    )))
}

fn write_planned_with(
    planned: Vec<Planned>,
    mut write_file: impl FnMut(&Path, &[u8]) -> Result<Written, Vec<Diagnostic>>,
) -> Result<Changes, Vec<Diagnostic>> {
    for item in &planned {
        match &item.old_text {
            Some(text) => check_before_write(&item.path, text)?,
            None => project::still_free(&item.path)?,
        }
    }
    let mut changes: Vec<FileChange> = Vec::with_capacity(planned.len());
    let mut warnings = Vec::new();
    for item in planned {
        let landed = match &item.new_text {
            Some(text) => project::folder_for(&item.path)
                .and_then(|()| write_file(&item.path, text.as_bytes())),
            None => project::remove(&item.path).map(|()| Written::Durable),
        };
        match landed {
            Ok(Written::Durable) => {}
            Ok(Written::DurabilityUnknown(e)) => warnings.push(not_durable(&item.path, &e)),
            Err(mut faults) => {
                if !changes.is_empty() {
                    let written = changes
                        .iter()
                        .map(|c| c.path.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    if let Some(first) = faults.first_mut() {
                        *first = first.clone().note(format!("already written: {written}"));
                    }
                }
                faults.append(&mut warnings);
                return Err(faults);
            }
        }
        changes.push(FileChange {
            path: item.path,
            diff: item.diff,
            written: true,
        });
    }
    Ok((changes, warnings))
}

fn not_durable(path: &Path, why: &std::io::Error) -> Diagnostic {
    let cause = format!(
        "{} was migrated, but its folder could not be flushed, so a power cut may undo it: {why}",
        path.display()
    );
    Diagnostic::warning(&codes::home::HOME_IO, cause).at(Location::file(path))
}

fn check_before_write(path: &Path, expected_text: &str) -> Result<(), Vec<Diagnostic>> {
    let lmeta = fs::symlink_metadata(path).map_err(|e| read_err(path, &e))?;
    if !lmeta.file_type().is_file() {
        return Err(unreadable(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let file = fs::File::open(path).map_err(|e| read_err(path, &e))?;
    let meta = file.metadata().map_err(|e| read_err(path, &e))?;
    let nlink = fs_file::hard_link_count(&file).map_err(|e| read_err(path, &e))?;
    if nlink > 1 {
        return Err(unreadable(format!(
            "{} has {nlink} hard links; migrating would break the link; nothing was written",
            path.display()
        )));
    }
    if !fs_file::is_writable(path, &meta) {
        return Err(unreadable(format!(
            "{} is read-only; nothing was written",
            path.display()
        )));
    }
    let current = config_text(&file).map_err(|e| read_err(path, &e))?;
    if current != expected_text {
        return Err(unreadable(format!(
            "{} changed on disk while migrating; nothing was written; rerun `fastgate config migrate`",
            path.display()
        )));
    }
    Ok(())
}

fn inspect_extra_json(root: &Path, path: &Path) -> Result<Vec<ExtraOldKey>, Vec<Diagnostic>> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(read_err(path, &e)),
    }
    let target = resolve_editable_path(path)?;
    let text = read_regular_file(&target)?;
    let tree = json_doc::parse(&text, &shown_path(root, &target)).map_err(|d| vec![*d])?;
    let mut found = Vec::new();
    for (old_key, new_key) in crate::config::load::migrate::numbers::held(&tree) {
        found.push(ExtraOldKey {
            file: target.clone(),
            old_key,
            new_key: Some(new_key),
        });
    }
    for (key, _) in crate::config::load::old_layout::removed(&tree) {
        let to = if key.starts_with("cache.") {
            folder::FASTIGNORE
        } else {
            "reads"
        };
        found.push(ExtraOldKey {
            file: target.clone(),
            old_key: key,
            new_key: Some(to.into()),
        });
    }
    if tree.at(&[share::OLD]).is_some() {
        found.push(ExtraOldKey {
            file: target.clone(),
            old_key: share::OLD.into(),
            new_key: None,
        });
    }
    if tree.at(&["testing"]).is_some() {
        found.push(ExtraOldKey {
            file: target.clone(),
            old_key: "testing".into(),
            new_key: Some("test".into()),
        });
    }
    for r in RENAMES.iter().filter(|r| r.in_project) {
        if tree.at(&parts(r.old)).is_some() {
            found.push(ExtraOldKey {
                file: target.clone(),
                old_key: r.old.into(),
                new_key: Some(r.new.into()),
            });
        }
    }
    Ok(found)
}

/// Resolves a symlink to the regular file it points to; keeps a plain regular file path unchanged.
fn resolve_editable_path(path: &Path) -> Result<PathBuf, Vec<Diagnostic>> {
    let lmeta = fs::symlink_metadata(path).map_err(|e| read_err(path, &e))?;
    if fs_file::is_link(&lmeta) {
        let target = fastgate_base::path::canonical(path).map_err(|e| read_err(path, &e))?;
        let meta = fs::metadata(&target).map_err(|e| read_err(&target, &e))?;
        if !meta.file_type().is_file() {
            return Err(unreadable(format!(
                "{} is not a regular file",
                target.display()
            )));
        }
        return Ok(target);
    }
    if !lmeta.file_type().is_file() {
        return Err(unreadable(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    Ok(path.to_path_buf())
}

/// The text of the regular file at `path`, opened without following a link, so what is read is
/// what was checked.
fn read_regular_file(path: &Path) -> Result<String, Vec<Diagnostic>> {
    let file = match regular::open(path) {
        Ok(Some(file)) => file,
        Ok(None) => return Err(read_err(path, &std::io::ErrorKind::NotFound.into())),
        Err(Refused::Failed(e)) => return Err(read_err(path, &e)),
        Err(_) => {
            return Err(unreadable(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
    };
    config_text(file).map_err(|e| read_err(path, &e))
}

fn read_err(path: &Path, err: &std::io::Error) -> Vec<Diagnostic> {
    unreadable(format!("could not read {}: {err}", path.display()))
}

fn unreadable(why: String) -> Vec<Diagnostic> {
    vec![Diagnostic::error(&codes::config::UNREADABLE, why)]
}

/// Replaces `path` whole, with any failure told as `FG2002`.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<Written, Vec<Diagnostic>> {
    atomic::write(path, bytes)
        .map_err(|e| unreadable(format!("could not write {}: {}", path.display(), e.cause)))
}

fn shown_path(root: &Path, path: &Path) -> PathBuf {
    if let Ok(rel) = path.strip_prefix(root) {
        return rel.to_path_buf();
    }
    if let Ok(canon_root) = fastgate_base::path::canonical(root)
        && let Ok(rel) = path.strip_prefix(&canon_root)
    {
        return rel.to_path_buf();
    }
    path.to_path_buf()
}

#[cfg(test)]
mod random_tests;
#[cfg(test)]
mod review_tests;
#[cfg(test)]
mod tests;
