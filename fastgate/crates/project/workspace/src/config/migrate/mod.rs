//! `fastgate config migrate`: rewrites config files in place from old key names to new tables,
//! preserving comments, line endings, BOM, and untouched lines, verifying three invariants before
//! any write, refusing read-only, hard-linked, or changed-on-disk files, and writing atomically.

mod cursor;
mod diff;
mod emit;
mod rewrite;
mod rules;
mod scan;
mod verify;

use crate::config::de::{Sink, read};
use crate::config::keys::global::GLOBAL_FILE;
use crate::config::load::include::Patterns;
use crate::config::load::migrate::{RENAMES, normalize_standalone, parts};
use crate::config::load::{EXTRA_FILE, Find, LOCAL_FILE, config_text, find};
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
}

/// One file that would change (or was rewritten).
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
    pub new_key: String,
}

/// Result of a migration run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrateReport {
    pub files: Vec<FileChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_json_old_keys: Vec<ExtraOldKey>,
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
pub fn migrate_project(
    which: &Find,
    home: Option<&Path>,
    user_home: Option<&Path>,
    opts: MigrateOptions,
) -> Result<MigrateReport, Vec<Diagnostic>> {
    let (root, project_file) = find(which).map_err(|d| vec![*d])?;
    let targets = collect_project_files(&root, &project_file, (home, user_home))?;
    let extra_json_old_keys = inspect_extra_json(&root, &project_file.with_file_name(EXTRA_FILE))?;
    let (files, warnings) = run_migration(&targets, &root, false, opts, |_| {})?;
    Ok(MigrateReport {
        files,
        extra_json_old_keys,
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
        global_note: Some(GLOBAL_COEXISTENCE_NOTE),
        warnings,
    })
}

fn collect_project_files(
    root: &Path,
    project_file: &Path,
    (home, user_home): (Option<&Path>, Option<&Path>),
) -> Result<Vec<PathBuf>, Vec<Diagnostic>> {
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
        folder: crate::config::load::folder::globs(root, home, user_home),
    };
    let (includes, diags, _) =
        crate::config::load::include::resolve(root, project_file, &globs, user_home);
    let errors: Vec<_> = diags
        .into_iter()
        .filter(|d| d.severity == fastgate_diag::Severity::Error)
        .collect();
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut raw_paths = vec![main_target];
    for inc in includes {
        raw_paths.push(resolve_editable_path(&inc)?);
    }
    let local = project_file.with_file_name(LOCAL_FILE);
    if fs::symlink_metadata(&local).is_ok() {
        raw_paths.push(resolve_editable_path(&local)?);
    }
    dedupe_by_file_id(raw_paths)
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

struct Planned {
    path: PathBuf,
    old_text: String,
    new_text: String,
    diff: String,
}

fn run_migration(
    paths: &[PathBuf],
    root: &Path,
    is_global: bool,
    opts: MigrateOptions,
    before_write: impl FnOnce(&[PathBuf]),
) -> Result<Changes, Vec<Diagnostic>> {
    let mut planned = Vec::new();
    let mut faults = Vec::new();
    for path in paths {
        match plan_one(path, root, is_global) {
            Ok(Some(item)) => planned.push(item),
            Ok(None) => {}
            Err(d) => faults.extend(d),
        }
    }
    if !faults.is_empty() {
        return Err(faults);
    }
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
    let new_text = rewrite::rewrite_toml(&old_text, is_global, &label)?;
    if new_text == old_text {
        return Ok(None);
    }
    verify::verify_migration(&old_text, &new_text, is_global, &shown)?;
    let diff = diff::unified(&label, &old_text, &new_text);
    Ok(Some(Planned {
        path: target,
        old_text,
        new_text,
        diff,
    }))
}

fn write_planned_with(
    planned: Vec<Planned>,
    mut write_file: impl FnMut(&Path, &[u8]) -> Result<Written, Vec<Diagnostic>>,
) -> Result<Changes, Vec<Diagnostic>> {
    for item in &planned {
        check_before_write(&item.path, &item.old_text)?;
    }
    let mut changes: Vec<FileChange> = Vec::with_capacity(planned.len());
    let mut warnings = Vec::new();
    for item in planned {
        match write_file(&item.path, item.new_text.as_bytes()) {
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
    if tree.at(&["testing"]).is_some() {
        found.push(ExtraOldKey {
            file: target.clone(),
            old_key: "testing".into(),
            new_key: "test".into(),
        });
    }
    for r in RENAMES.iter().filter(|r| r.in_project) {
        if tree.at(&parts(r.old)).is_some() {
            found.push(ExtraOldKey {
                file: target.clone(),
                old_key: r.old.into(),
                new_key: r.new.into(),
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
