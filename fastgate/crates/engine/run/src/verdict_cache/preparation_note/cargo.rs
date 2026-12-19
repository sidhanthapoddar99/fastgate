//! A profile directory can change without leaving a file behind. Mention
//! dep-info only for a visible file, never on the strength of a folder stamp.
use super::super::around;
use fastgate_cache::{
    declared::may_read_ignored, ordinary::PreparationChange, outputs::CARGO_MARKER,
};
use fastgate_workspace::{
    boundary::Scope,
    config::{Loaded, RunKind},
    git::Repo,
    select::Pattern,
};
use std::path::Path;

pub(super) fn advise(note: &mut PreparationChange, loaded: &Loaded, repo: &Repo) {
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
        " Keep Cargo scratch in `{name}` separate from published inputs."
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
        .find(|at| {
            loaded
                .root
                .join(at)
                .join(CARGO_MARKER)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        })?;
    Some((root, dep))
}

/// The suggestion affects the whole project, including unselected targets.
fn consumed(loaded: &Loaded, root: &str) -> bool {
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
    for step in loaded.config.steps.values() {
        reads.extend(step.inputs.iter().map(around::placed));
    }
    if may_read_ignored(&reads, &[format!("{root}/")]) {
        return true;
    }
    let absolute = loaded.root.join(root);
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
                .is_none_or(|scope| scope.may_include(root))
            || tool_reads(&run.kind, cwd, &absolute)
        {
            return true;
        }
    }
    loaded.config.steps.values().any(|step| {
        step.argv
            .iter()
            .chain(&step.wrap)
            .chain(step.env.values())
            .any(|word| mentions_tree(&loaded.root, word, &absolute, root))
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
