//! How the answers of the project's run graph stand to those of the passes, for a person or a
//! program that asks, and for the kept runs. A run's normal output says nothing of it.

mod beside;

pub(crate) use beside::beside;

use fastgate_cache::ordinary::compared::{Afterwards, Compared, Together};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How many targets or checks of a run had each result.
#[derive(Default, Serialize)]
struct Counts {
    both_reuse: u64,
    both_run: u64,
    only_passes_reuse: u64,
    only_graph_reuses: u64,
    not_compared: u64,
    /// Those that the graph would have reused and that then ended red over the same files.
    wrong_greens: u64,
}

/// The counts over the targets of a report, each part of a split one for itself.
pub(crate) fn of_targets(targets: &Value) -> Option<Value> {
    let targets = || targets.as_array().into_iter().flatten();
    let parts = targets().filter_map(|target| target["parts"].as_array());
    counts(targets().chain(parts.flatten()).map(|row| &row["cache"]))
}

/// The counts over the notes of the passes in `caches`. `None` where no graph was asked.
pub(crate) fn counts<'v>(caches: impl Iterator<Item = &'v Value>) -> Option<Value> {
    let mut counts = Counts::default();
    let mut any = false;
    for graph in caches.map(|cache| &cache["graph"]) {
        let Ok(result) = Together::deserialize(&graph["result"]) else {
            continue;
        };
        any = true;
        *match result {
            Together::BothReuse => &mut counts.both_reuse,
            Together::BothRun => &mut counts.both_run,
            Together::OnlyPassesReuse => &mut counts.only_passes_reuse,
            Together::OnlyGraphReuses => &mut counts.only_graph_reuses,
            Together::NotCompared => &mut counts.not_compared,
        } += 1;
        let afterwards = Afterwards::deserialize(&graph["afterwards"]).ok();
        counts.wrong_greens += u64::from(afterwards == Some(Afterwards::WrongGreen));
    }
    any.then(|| serde_json::to_value(counts).expect("numbers are JSON"))
}

/// What the note `cache` says of the graph, in one line.
pub(crate) fn line(cache: &Value) -> Option<String> {
    let compared = Compared::deserialize(cache.get("graph")?).ok()?;
    let why = compared.why.as_deref().unwrap_or("nobody knows why");
    let origin = compared.origin.as_deref().unwrap_or("unknown");
    let mut line = if compared.decided {
        match compared.result {
            Together::BothReuse => {
                format!("reused the result of run {origin} (the passes agreed)")
            }
            Together::BothRun => format!("ran it, because {why} (the passes agreed)"),
            Together::OnlyPassesReuse => {
                format!("ran it, because {why} (the passes would have reused)")
            }
            Together::OnlyGraphReuses => format!(
                "reused the result of run {origin} (the passes saw: {})",
                compared.saw.join("; ")
            ),
            Together::NotCompared => format!("could not decide, because {why}"),
        }
    } else {
        match compared.result {
            Together::BothReuse => format!("it would have reused the result of run {origin} too"),
            Together::BothRun => format!("it would have run it too, because {why}"),
            Together::OnlyPassesReuse => format!("it would have run it, because {why}"),
            Together::OnlyGraphReuses => format!(
                "it alone would have reused the result of run {origin}. The passes saw: {}",
                compared.saw.join("; ")
            ),
            Together::NotCompared => format!("not compared, because {why}"),
        }
    };
    line.push_str(&match compared.afterwards {
        None | Some(Afterwards::Unknown) => String::new(),
        Some(Afterwards::Same) => ". The fresh run found the same".to_owned(),
        Some(Afterwards::OtherCases) => {
            format!(
                ". The fresh run found others: {}",
                compared.others.join(", ")
            )
        }
        Some(Afterwards::Red) => {
            ". The fresh run ended red, and nobody can say that its files stood still".to_owned()
        }
        Some(Afterwards::WrongGreen) => {
            ". WRONG GREEN: the fresh run ended red over the same files".to_owned()
        }
    });
    Some(format!("run graph: {line}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(result: &str, afterwards: Option<&str>) -> Value {
        json!({"cache": {"graph": {"result": result, "afterwards": afterwards}}})
    }

    #[test]
    fn each_target_and_each_part_counts_once() {
        let targets = json!([
            row("both_reuse", None),
            row("both_reuse", Some("wrong_green")),
            row("both_run", None),
            {"cache": {"state": "fresh"}},
            {"parts": [
                row("only_graph_reuses", Some("wrong_green")),
                row("only_passes_reuse", None),
                row("not_compared", None),
            ]},
        ]);
        let counts = json!({
            "both_reuse": 2, "both_run": 1, "only_passes_reuse": 1, "only_graph_reuses": 1,
            "not_compared": 1, "wrong_greens": 2,
        });
        assert_eq!(of_targets(&targets), Some(counts));
        assert_eq!(
            of_targets(&json!([{"cache": {"state": "fresh"}}, {}])),
            None
        );
    }

    #[test]
    fn a_wrong_green_says_so_and_what_the_passes_saw() {
        let cache = json!({"graph": {
            "result": "only_graph_reuses", "origin": "run-1", "saw": ["another tools", "a pass"],
            "afterwards": "wrong_green",
        }});
        let line = line(&cache).expect("a line");
        assert_eq!(
            line,
            "run graph: it alone would have reused the result of run run-1. The passes saw: \
             another tools; a pass. WRONG GREEN: the fresh run ended red over the same files"
        );
        assert_eq!(super::line(&json!({"state": "fresh"})), None);
    }

    #[test]
    fn decided_mode_speaks_of_what_the_graph_did() {
        let cases = [
            (
                json!({"graph": {"result": "both_reuse", "decided": true, "origin": "run-1"}}),
                "run graph: reused the result of run run-1 (the passes agreed)",
            ),
            (
                json!({"graph": {"result": "both_run", "decided": true, "why": "it holds no result of this work"}}),
                "run graph: ran it, because it holds no result of this work (the passes agreed)",
            ),
            (
                json!({"graph": {"result": "only_passes_reuse", "decided": true, "why": "another run is open"}}),
                "run graph: ran it, because another run is open (the passes would have reused)",
            ),
            (
                json!({"graph": {"result": "only_graph_reuses", "decided": true, "origin": "run-1", "saw": ["no pass"]}}),
                "run graph: reused the result of run run-1 (the passes saw: no pass)",
            ),
            (
                json!({"graph": {"result": "not_compared", "decided": true, "why": "the graph did not answer"}}),
                "run graph: could not decide, because the graph did not answer",
            ),
        ];
        for (cache, expected) in cases {
            assert_eq!(line(&cache).as_deref(), Some(expected));
        }
    }
}
