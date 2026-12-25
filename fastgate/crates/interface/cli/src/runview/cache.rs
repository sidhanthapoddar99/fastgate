//! What a run says of its caches: Go's own, a shared step that moved an input, and the passes that
//! matched and could not answer.

use fastgate_lang_go::cache::{Source, trimpath::Trimpath};
use fastgate_workspace::config::{Run, RunKind};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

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
pub(crate) fn preparation(cache: &Value) -> Option<String> {
    let detail = cache.get("preparation")?;
    let change: fastgate_cache::ordinary::PreparationChange =
        serde_json::from_value(detail.clone()).ok()?;
    Some(change.message())
}

/// One line when a target ran although a pass matched, such as while the file that declares its
/// boundary is not committed, with the reason that its cache note gives.
pub(crate) fn unused_passes(doc: &Value) -> Option<String> {
    let rows = super::rows(doc, "targets");
    let rows = rows.flat_map(|target| std::iter::once(target).chain(super::rows(target, "parts")));
    let held: Vec<_> = rows
        .filter(|row| row["cache"]["state"] == "fresh" && row["cache"]["origin"].is_string())
        .filter_map(|row| Some((row["name"].as_str()?, row["cache"]["why"].as_str()?)))
        .collect();
    let ran = match held[..] {
        [] => return None,
        [(name, _)] => format!("`{name}` ran although its pass matches"),
        _ => format!("{} checks ran although their passes match", held.len()),
    };
    let why: BTreeSet<_> = held.iter().map(|(_, why)| *why).collect();
    let why = why.into_iter().collect::<Vec<_>>().join("; ");
    Some(super::verdict::single_line(&format!("{ran}: {why}")))
}

#[cfg(test)]
mod tests {
    use super::unused_passes;
    use serde_json::{Value, json};

    fn row(name: &str, state: &str, origin: Option<&str>, why: &str) -> Value {
        json!({"name": name, "cache": {"state": state, "why": why, "origin": origin}})
    }

    #[test]
    fn a_pass_that_matched_and_could_not_answer_is_told_in_one_line() {
        let why = "commit `.fastgate/boundaries/api.yaml` before relying on its boundaries";
        let one = row("a", "fresh", Some("r"), why);
        let others = [
            row("miss", "fresh", None, "no verified pass matches"),
            row("reused", "reused", Some("r"), "matches"),
            row("sample", "sampled", Some("r"), "a sample"),
        ];
        let said = |rows: &[Value]| unused_passes(&json!({"targets": rows}));
        assert_eq!(said(&others), None);
        assert_eq!(
            said(&[&others[..], std::slice::from_ref(&one)].concat()).as_deref(),
            Some(
                "`a` ran although its pass matches: commit `.fastgate/boundaries/api.yaml` before relying on its boundaries"
            )
        );
        let two = [one, row("b", "fresh", Some("r"), why)];
        assert_eq!(
            said(&two).as_deref(),
            Some(
                "2 checks ran although their passes match: commit `.fastgate/boundaries/api.yaml` before relying on its boundaries"
            )
        );
        let split = json!({"name": "all", "parts": two});
        assert!(said(&[split]).is_some_and(|said| said.starts_with("2 checks")));
    }
}
