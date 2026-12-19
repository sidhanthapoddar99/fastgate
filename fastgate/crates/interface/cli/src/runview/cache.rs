//! Go build-cache and trimpath explanations.

use fastgate_lang_go::cache::{Source, trimpath::Trimpath};
use fastgate_workspace::config::{Run, RunKind};
use std::collections::BTreeMap;

pub(crate) fn detail(target: &str, runs: &BTreeMap<String, Run>) -> Option<String> {
    let sources = go_sources(target, runs);
    (!sources.is_empty()).then(|| sources.join(". "))
}

fn go_sources(target: &str, runs: &BTreeMap<String, Run>) -> Vec<String> {
    let Some(run) = runs.get(target) else {
        return Vec::new();
    };
    match &run.kind {
        RunKind::Go(go) => vec![format!(
            "{target}: {}. {}",
            Source::of(&run.env).reason(),
            Trimpath::of(go.trimpath, &run.env).reason()
        )],
        RunKind::Parts(parts) => parts
            .iter()
            .flat_map(|part| go_sources(part, runs))
            .collect(),
        _ => Vec::new(),
    }
}

/// Render the same bounded comparison in a run and a retained explanation.
pub(crate) fn preparation(cache: &serde_json::Value) -> Option<String> {
    let detail = cache.get("preparation")?;
    let change: fastgate_cache::ordinary::PreparationChange =
        serde_json::from_value(detail.clone()).ok()?;
    Some(change.message())
}
