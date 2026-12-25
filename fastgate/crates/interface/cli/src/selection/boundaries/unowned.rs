//! The files that no boundary has, for a project whose `strict` refuses them. The gate asks for the
//! files of its change, and `fastgate check` for all that Git tracks, so both follow one rule.

use fastgate_cache::declared::of_every_target;
use fastgate_diag::{Diagnostic, codes::config as code};
use fastgate_lint::inputs::configs::shown;
use fastgate_run::verdict_cache::{self, Look};
use fastgate_workspace::boundary::{Tracking, default_ignored_as, is_for_editors};
use fastgate_workspace::config::{Loaded, PROJECT_FOLDER};
use fastgate_workspace::git::Repo;
use std::collections::BTreeSet;
use std::path::Path;

/// As many names as a person reads at once.
const NAMED: usize = 10;

/// An error that names those of `files` that belong to no boundary and count, when the project
/// wants none.
pub(crate) fn fault<'a>(
    loaded: &Loaded,
    files: impl IntoIterator<Item = (&'a str, Tracking)>,
) -> Option<Diagnostic> {
    fault_with_look(loaded, files, None)
}

/// As [`fault`], reusing an existing checkout look when the caller already built one.
pub(crate) fn fault_with_look<'a>(
    loaded: &Loaded,
    files: impl IntoIterator<Item = (&'a str, Tracking)>,
    look: Option<&Look>,
) -> Option<Diagnostic> {
    if !loaded.project.gate.unowned_code {
        return None;
    }
    let config: BTreeSet<String> = loaded
        .config_files()
        .map(|file| shown(&loaded.root, file))
        .collect();
    let left = files.into_iter().filter(|(path, tracking)| {
        !config.contains(*path)
            && counts(loaded, path, *tracking)
            && std::fs::symlink_metadata(loaded.root.join(path)).is_ok()
    });
    let left = no_settings_with_look(loaded, left.map(|(path, _)| path).collect(), look);
    let named = left.iter().take(NAMED);
    let mut names: Vec<String> = named
        .map(|path| format!("`{}`", path.escape_debug()))
        .collect();
    if left.len() > NAMED {
        names.push(format!("and {} more", left.len() - NAMED));
    }
    let hint = "put each one in a boundary or in `.fastignore`";
    let say = |names: String| {
        let why = format!("no boundary has {names}");
        Diagnostic::error(&code::UNOWNED_CODE, why).note(hint)
    };
    (!names.is_empty()).then(|| say(names.join(", ")))
}

/// `paths` without the settings of the project's test tools. An edit of one brings its tests back,
/// so it has an owner where no boundary holds it.
pub(super) fn no_settings_with_look<'p>(
    loaded: &Loaded,
    paths: Vec<&'p str>,
    look: Option<&Look>,
) -> Vec<&'p str> {
    if paths.is_empty() {
        return paths;
    }
    let owned;
    let look = match look {
        Some(look) => look,
        None => {
            let names = Repo::open_kept(&loaded.root).and_then(|repo| repo.first_candidates());
            owned = Look::of_names(loaded, names.unwrap_or_default());
            &owned
        }
    };
    crate::languages::known(|languages| {
        verdict_cache::no_settings(languages, (loaded, look), paths)
    })
}

/// Whether the file counts, no boundary has it and no rule leaves it out. A document counts nowhere,
/// and fastgate's own files are no part of the project's code. One that every target counts, such as
/// a lock file, belongs to them all.
pub(super) fn counts(loaded: &Loaded, path: &str, tracking: Tracking) -> bool {
    let own = path == PROJECT_FOLDER
        || path.starts_with(".fastgate/")
        || path == ".fastignore"
        || path.ends_with("/.fastignore");
    !own && loaded.compiled.rules().hits(path).is_empty()
        && !default_ignored_as(path, tracking)
        && !is_for_editors(path)
        && !of_every_target(path)
        && !loaded.project.fastignore.skips(Path::new(path), false)
}
