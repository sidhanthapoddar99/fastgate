//! The checks that are not green in this checkout, although no change leads to them.

use super::Found;
use fastgate_cache::ordinary::Results;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::Unseen;

/// Each target whose last end in this checkout was not green. One that was asked over some files
/// alone is found once for each of them that is still there.
pub(super) fn found(loaded: &Loaded, store: Option<&Results>) -> Vec<Found> {
    let targets = loaded.config.model.targets.keys();
    let found = targets.filter_map(|target| {
        let known = store?.not_green(&loaded.root, target)?;
        let by = Unseen::NotGreen {
            since_ms: known.since_ms,
        };
        let one = |path| Found {
            target: target.clone(),
            path,
            by,
            kept_by: None,
        };
        let there = |file: &String| loaded.root.join(file).exists();
        Some(match known.files {
            None => vec![one(None)],
            Some(files) => (files.into_iter().filter(there))
                .map(|file| one(Some(file)))
                .collect(),
        })
    });
    found.flatten().collect()
}
