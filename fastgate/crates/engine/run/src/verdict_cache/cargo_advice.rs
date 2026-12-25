//! A profile directory can change without leaving a file behind. Mention
//! dep-info only for a visible file, never on the strength of a folder stamp.
use crate::process::redact::Redactor;
use fastgate_cache::{declared::may_read_ignored, ordinary::PreparationChange};
use fastgate_workspace::{
    boundary::Scope,
    config::{Loaded, RunKind},
    git::Repo,
    select::Pattern,
};
use std::path::Path;

pub(super) fn advise(
    note: &mut PreparationChange,
    loaded: &Loaded,
    repo: &Repo,
    redactor: &Redactor,
) {
    if let Some(text) = note
        .paths
        .iter()
        .find_map(|name| program(loaded, repo, redactor, Path::new(name), false))
    {
        note.remedy.push(' ');
        note.remedy.push_str(&text);
        return;
    }
    let Some((root, dep)) = note
        .paths
        .iter()
        .filter_map(|name| cargo_path(name, loaded, repo))
        .max_by_key(|(_, dep)| *dep)
    else {
        return;
    };
    let Some(name) = fastgate_base::path::slashes(root) else {
        return;
    };
    if name.contains(['`', '\n', '\r']) {
        return;
    }
    if dep {
        note.remedy
            .push_str(" A changed .d file is probable Cargo dep-info.");
    }
    note.remedy.push_str(&format!(
        " Keep Cargo scratch in `{name}` separate from files that tests read."
    ));
    if let Some(hint) = loaded.project.fastignore.unused_folder_hint(root)
        && !consumed(loaded, &name)
    {
        note.remedy.push(' ');
        note.remedy.push_str(&hint);
    }
}

fn cargo_path<'a>(name: &'a str, loaded: &Loaded, repo: &Repo) -> Option<(&'a Path, bool)> {
    let local = Path::new(name).strip_prefix(&repo.prefix).ok()?;
    let full =
        fastgate_base::fs::link::within(&loaded.root, &loaded.root.join(local), |_, link| !link)?;
    let meta = full.symlink_metadata().ok()?;
    let dep = meta.is_file() && local.extension().is_some_and(|ext| ext == "d");
    if !dep && !meta.is_dir() {
        return None;
    }
    let root = local
        .ancestors()
        .skip(usize::from(dep))
        .take_while(|at| !at.as_os_str().is_empty())
        .find(|at| fastgate_base::ignored::cargo_builds_in(&loaded.root.join(at)))?;
    Some((root, dep))
}

/// The suggestion affects the whole project, including unselected targets.
fn consumed(loaded: &Loaded, root: &str) -> bool {
    // A nested build may publish something the outer build never reads.
    if loaded
        .declared_target_dirs()
        .iter()
        .any(|(_, dir)| dir != Path::new(root) && dir.starts_with(root))
    {
        return true;
    }
    let model = loaded.compiled.model();
    let mut reads: Vec<_> = model
        .targets
        .values()
        .flat_map(|t| t.inputs())
        .cloned()
        .collect();
    for db in model.databases.values() {
        reads.extend(db.globs.iter().chain(&db.files).cloned());
    }
    for (_, prereq) in loaded.config.all_prerequisites() {
        reads.extend(prereq.read_patterns());
    }
    for resource in loaded.project.resource.values() {
        reads.extend(resource.value.input_patterns(&loaded.root));
    }
    if may_read_ignored(&reads, &[format!("{root}/")]) {
        return true;
    }
    let absolute = loaded.root.join(root);
    if check_reads(loaded, root, &absolute) {
        return true;
    }
    for (name, run) in &loaded.config.runs {
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let mentions = |word: &String| mentions_tree(cwd, word, &absolute, root);
        if cwd.starts_with(&absolute)
            || run
                .kind
                .arguments()
                .chain(&run.wrap)
                .chain(run.env.values())
                .any(mentions)
            || Scope::new(&loaded.project, name)
                .ok()
                .is_none_or(|scope| scope.may_take_back_below(root))
            || tool_reads(&run.kind, cwd, &absolute)
        {
            return true;
        }
    }
    loaded
        .config
        .all_prerequisites()
        .into_iter()
        .any(|(_, prereq)| {
            let cwd = prereq.cwd(&loaded.root);
            cwd.starts_with(&absolute)
                || prereq
                    .arg_words()
                    .into_iter()
                    .chain(prereq.env_values())
                    .any(|word| mentions_tree(&cwd, word, &absolute, root))
        })
}

// Native lint, format and typecheck units are separate from test runs.
// Their tools and operands resolve from the unit root, even when unselected.
fn check_reads(loaded: &Loaded, root: &str, absolute: &Path) -> bool {
    loaded.config.checks.values().any(|check| {
        let unit = &check.unit;
        let cwd = unit.cwd(&loaded.root);
        let Ok(paths) = unit
            .paths
            .iter()
            .map(|path| fastgate_workspace::check::paths::normalize(path))
            .collect::<Result<Vec<_>, _>>()
        else {
            return true;
        };
        cwd.starts_with(absolute)
            || unit
                .executable
                .iter()
                .chain(&unit.launcher)
                .chain(&unit.args)
                .chain(&unit.project_file)
                .any(|word| mentions_tree(&cwd, word, absolute, root))
            || reads_paths(&paths, &cwd, absolute)
    })
}

// Extra matches only suppress advice. A wrapper or an environment value
// can embed a path, and a direct operand can be relative to the target.
fn mentions_tree(cwd: &Path, word: &str, absolute: &Path, root: &str) -> bool {
    let word = word.replace('\\', "/");
    parent_reference(&word)
        || word.contains(root)
        || cwd.join(&word).starts_with(absolute)
        || absolute
            .strip_prefix(cwd)
            .ok()
            .and_then(fastgate_base::path::slashes)
            .is_some_and(|relative| word.contains(&relative))
}

// Resolving a parent component may cross a link, even in a tool argument
// such as --input=../bin. Suppress advice when the destination is uncertain.
fn parent_reference(word: &str) -> bool {
    word.contains("../") || word == ".." || word.ends_with("/..")
}

fn tool_reads(kind: &RunKind, cwd: &Path, root: &Path) -> bool {
    let paths = match kind {
        RunKind::PerFile(per_file) => &per_file.files,
        RunKind::Suite(suite) => {
            if suite.executable.as_ref().is_some_and(|exe| {
                cwd.join(exe).starts_with(root)
                    || exe
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
            }) {
                return true;
            }
            &suite.paths
        }
        _ => return false,
    };
    reads_paths(paths, cwd, root)
}

fn reads_paths(paths: &[String], cwd: &Path, root: &Path) -> bool {
    if paths
        .iter()
        .any(|path| parent_reference(&path.replace('\\', "/")))
    {
        return true;
    }
    let reads: Vec<_> = paths
        .iter()
        .map(|path| Pattern::in_file(path.clone(), cwd))
        .collect();
    let local = root.strip_prefix(cwd).unwrap_or(root);
    fastgate_base::path::slashes(local)
        .is_none_or(|dir| may_read_ignored(&reads, &[format!("{dir}/")]))
}

/// Explain only an already visible file, never a program inferred from
/// a profile directory. A declaration does not establish who wrote it.
pub(super) fn program(
    loaded: &Loaded,
    repo: &Repo,
    redactor: &Redactor,
    path: &Path,
    observed: bool,
) -> Option<String> {
    let local = path.strip_prefix(&repo.prefix).ok()?;
    let name = fastgate_base::path::slashes(local)?;
    if name.contains(['`', '\n', '\r']) {
        return None;
    }
    let mut declarations = loaded
        .declared_target_dirs()
        .iter()
        .filter(|(_, dir)| local != dir && local.starts_with(dir));
    let (target, root) = declarations.next()?;
    if declarations.next().is_some() {
        return None;
    }
    let full =
        fastgate_base::fs::link::within(&loaded.root, &loaded.root.join(local), |_, link| !link)?;
    let meta = full.symlink_metadata().ok()?;
    if !meta.is_file() || !fastgate_cache::files::ignored::is_program(&name, &meta) {
        return None;
    }
    let owner = redactor.apply(target);
    let mut text = format!(
        "`{name}` is under the folder that `{}` names as `target-dir`. If a test needs this program, copy it to another place, by hand or in a recipe that the test names in `recipes`. Run that copy and name it in `reads`.",
        owner.escape_debug()
    );
    let rules = &loaded.project.fastignore;
    if !observed
        && let Some(hint) = rules.unused_folder_hint(root)
        && let Some(folder) = fastgate_base::path::slashes(root)
        && !consumed(loaded, &folder)
    {
        text.push(' ');
        text.push_str(&hint);
    }
    Some(text)
}
