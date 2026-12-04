//! Go build-cache and trimpath explanations.

use fastgate_config::{Run, RunKind};
use fastgate_run::go_test::{cache::Source, trimpath::Trimpath};
use std::collections::BTreeMap;

pub fn detail(target: &str, runs: &BTreeMap<String, Run>) -> Option<String> {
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
