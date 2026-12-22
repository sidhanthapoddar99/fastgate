//! The files a target's build read that its boundary and reads leave out, from the project's list.

use fastgate_diag::Diagnostic;
use fastgate_run::verdict_cache::compiled_warning;
use fastgate_workspace::config::Loaded;

/// One warning for each target, with every file, so its `reads` can be written from it. Nothing is
/// built or searched for it.
pub(super) fn warnings(loaded: &Loaded) -> Vec<Diagnostic> {
    all(loaded).unwrap_or_default()
}

fn all(loaded: &Loaded) -> Option<Vec<Diagnostic>> {
    let location = fastgate_store::locate().ok()?;
    if !location.path.is_dir() {
        return None;
    }
    let home = fastgate_store::Home::open(&location).ok()?;
    let id = crate::runview::project_id(loaded).ok()?;
    let store = fastgate_cache::ordinary::Results::open_read_only(&home, &id).ok()?;
    let list = store.compiled();
    let mut listed = list
        .iter()
        .filter(|(target, _)| loaded.config.model.targets.contains_key(*target))
        .peekable();
    listed.peek()?;
    let repo = fastgate_workspace::git::Repo::open_kept(&loaded.root).ok()?;
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    let warnings = listed.filter_map(|(target, read)| {
        let read: Vec<String> = read.iter().cloned().collect();
        compiled_warning(loaded, (target, &read), &repo.prefix, &redactor, usize::MAX)
    });
    Some(warnings.collect())
}
