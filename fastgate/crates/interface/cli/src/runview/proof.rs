//! What a target, a part of one or a checker's unit worked on and what its result rests on, as the
//! `proof` of its row in a report. This is the one place that writes it and that reads it back.

use fastgate_analytics::commands::Proof;
use fastgate_cache::ordinary::VerdictNote;
use fastgate_run::verdict_cache::Told;
use serde_json::{Value, json};
use std::time::Duration;

/// How something that has a result ended.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct End<'a> {
    /// What was decided about its pass.
    pub note: Option<&'a VerdictNote>,
    /// Whether an earlier pass answered it.
    pub reused: bool,
    /// Whether its own tests or findings failed it.
    pub red: bool,
    pub build: Option<&'a str>,
    /// In milliseconds since the Unix epoch.
    pub first_red_ms: Option<u64>,
}

impl End<'_> {
    /// Its `proof`, in which what nobody knows is `null`.
    pub(crate) fn document(&self) -> Value {
        let told = self.note.map(Told::of).unwrap_or_default();
        let (checked, why) = match (self.reused, self.red, told.kept) {
            (true, ..) => (Some(Proof::REUSED), None),
            (_, true, _) => (Some(Proof::RED), None),
            (.., Some(Ok(()))) => (Some(Proof::STORED), None),
            (.., Some(Err(why))) => (Some(Proof::NOT_STORED), Some(why)),
            (.., None) => (None, None),
        };
        json!({
            "work": told.work.map(hash),
            "build": self.build,
            "evidence": told.evidence.map(hash),
            "checked": checked,
            "checked_why": why,
            "first_red_ms": self.first_red_ms,
        })
    }
}

/// A hash as a report shows it. As a number it would lose its last digits in many readers of JSON.
fn hash(number: i64) -> String {
    format!("{number:016x}")
}

/// What the row of `target`, or of its `part`, says in the report of a command that started at
/// `started_ms`. Nothing is known of one whose row has no `proof`, such as one that never started.
pub(crate) fn read(
    kind: &str,
    (target, part): (&str, Option<&str>),
    row: &Value,
    started_ms: i64,
) -> Proof {
    let proof = &row["proof"];
    let text = |key: &str| proof[key].as_str().map(str::to_owned);
    let hash = |key: &str| i64::from_str_radix(proof[key].as_str()?, 16).ok();
    let first_red = proof["first_red_ms"].as_i64();
    Proof {
        kind: kind.to_owned(),
        target: target.to_owned(),
        part: part.map(str::to_owned),
        work: hash("work"),
        build: text("build"),
        evidence: hash("evidence"),
        checked: text("checked"),
        checked_why: text("checked_why"),
        first_red: first_red.map(|at| since(started_ms, at)),
        ..Proof::default()
    }
}

/// From the start of a command to `at`, both in milliseconds since the Unix epoch. The two come
/// from two clocks, so a moment can seem to lie before the start.
pub(crate) fn since(started_ms: i64, at: i64) -> Duration {
    Duration::from_millis(u64::try_from(at.saturating_sub(started_ms)).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_gives_back_the_proof_that_was_written_into_it() {
        let end = End {
            red: true,
            build: Some("group"),
            first_red_ms: Some(1_700),
            ..End::default()
        };
        let row = json!({"name": "part", "proof": end.document()});
        let read = read("test", ("whole", Some("part")), &row, 1_000);
        assert_eq!(
            read,
            Proof {
                kind: Proof::TEST.into(),
                target: "whole".into(),
                part: Some("part".into()),
                build: Some("group".into()),
                checked: Some(Proof::RED.into()),
                first_red: Some(Duration::from_millis(700)),
                ..Proof::default()
            }
        );
        let both = [0, 1, i64::MAX].map(|n| {
            let row = json!({"proof": {"work": hash(n), "evidence": hash(n)}});
            let read = super::read("lint", ("a", None), &row, 0);
            (read.work, read.evidence)
        });
        assert_eq!(both, [0, 1, i64::MAX].map(|n| (Some(n), Some(n))));
    }

    #[test]
    fn what_nobody_knows_is_null_and_never_left_out() {
        let green = End::default().document();
        let keys = [
            "work",
            "build",
            "evidence",
            "checked",
            "checked_why",
            "first_red_ms",
        ];
        for key in keys {
            assert_eq!(green.get(key), Some(&Value::Null), "{key}");
        }
        assert_eq!(
            green.as_object().map(serde_json::Map::len),
            Some(keys.len())
        );
        let reused = End {
            reused: true,
            ..End::default()
        };
        assert_eq!(reused.document()["checked"], Proof::REUSED);
    }
}
