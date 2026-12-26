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
    let store = crate::runview::kept_results(loaded, None)?;
    let list = store.compiled();
    let mut listed = list
        .iter()
        .filter(|(target, _)| loaded.config.model.targets.contains_key(*target))
        .peekable();
    listed.peek()?;
    let repo = fastgate_workspace::git::Repo::open_kept(&loaded.root).ok()?;
    let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
    let warnings = crate::languages::known(|languages| {
        let warnings = listed.filter_map(|(target, _)| {
            let settings = store.fact_part_hex(&loaded.counted(target)?);
            let read = list.confirmed(target, &settings)?;
            let read: Vec<String> = read.iter().cloned().collect();
            let known = (loaded, languages);
            compiled_warning(known, (target, &read), &repo.prefix, &redactor, usize::MAX)
        });
        warnings.collect()
    });
    Some(warnings)
}
