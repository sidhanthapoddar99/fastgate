//! Resolve tracked files for per-file command targets.

use fastgate_run::command::per_file::{self, Plan};
use fastgate_workspace::config::{Loaded, RunKind};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn for_run(
    loaded: &Loaded,
    selected: &[String],
    job: Option<&crate::frame::TargetJob>,
) -> Result<BTreeMap<String, Plan>, String> {
    let mut targets = BTreeSet::new();
    if let Some(part) = job.and_then(|job| job.part.as_ref()) {
        targets.insert(part.as_str());
    } else {
        for target in selected {
            match &loaded.config.runs[target].kind {
                RunKind::Parts(parts) => targets.extend(parts.iter().map(String::as_str)),
                _ => {
                    targets.insert(target.as_str());
                }
            }
        }
    }
    let mut tracked_paths = None;
    let mut plans = BTreeMap::new();
    for target in targets {
        let RunKind::PerFile(settings) = &loaded.config.runs[target].kind else {
            continue;
        };
        let paths = match &tracked_paths {
            Some(paths) => paths,
            None => tracked_paths.insert(per_file::tracked_paths(&loaded.root)?),
        };
        let files = per_file::inventory(&loaded.root, paths, settings)?;
        let plan = Plan { files };
        plans.insert(target.to_owned(), plan);
    }
    Ok(plans)
}
