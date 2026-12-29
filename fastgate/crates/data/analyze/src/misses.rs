//! Identify repeated changes to a single part of a pass key without guessing who set it.

use crate::numbers::{millis, own_time};
use fastgate_analytics::commands::{Command, WhyRan};
use fastgate_analytics::insights::INPUT_CHANGES_CODE;
use fastgate_analytics::outcome::PASSED;
use fastgate_base::format::duration;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Serialize)]
pub struct MissAdvice {
    pub code: &'static str,
    pub project: String,
    pub kind: String,
    pub target: String,
    pub input: String,
    pub first_name: Option<String>,
    pub misses: usize,
    pub check_ms: u64,
    pub message: String,
    pub next: Vec<String>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Key<'a> {
    project: &'a str,
    kind: &'a str,
    target: &'a str,
    input: &'a str,
    first: Option<&'a str>,
}

type Groups<'a> = BTreeMap<Key<'a>, (usize, Duration)>;

fn add<'a>(
    groups: &mut Groups<'a>,
    project: &'a str,
    kind: &'a str,
    target: &'a str,
    time: Duration,
    reason: Option<&'a WhyRan>,
) {
    let Some(reason) = reason.filter(|why| why.is(WhyRan::CHANGED)) else {
        return;
    };
    let [input] = reason.changed.as_slice() else {
        return;
    };
    if time.is_zero()
        || !matches!(
            input.as_str(),
            "environment" | "tools" | "toolchain" | "settings"
        )
    {
        return;
    }
    let first = reason.name.as_deref().filter(|_| input == "environment");
    let key = Key {
        project,
        kind,
        target,
        input,
        first,
    };
    let (count, total) = groups.entry(key).or_default();
    *count += 1;
    *total = total.saturating_add(time);
}

pub fn recurring_misses(runs: &[&Command]) -> Vec<MissAdvice> {
    let mut groups = Groups::new();
    for run in runs {
        if run.asked_for_new_runs() || run.edited.is_some() {
            continue;
        }
        for t in &run.targets {
            if t.kind == "test" && t.status == PASSED && run.filter.is_none() {
                add(
                    &mut groups,
                    &run.project,
                    &t.kind,
                    &t.target,
                    own_time(t),
                    t.why_ran.as_ref(),
                );
            }
        }
        for u in &run.units {
            if !u.reused
                && u.status == PASSED
                && let Some(time) = u.time
            {
                add(
                    &mut groups,
                    &run.project,
                    &u.step,
                    &u.unit,
                    time,
                    u.why_ran.as_ref(),
                );
            }
        }
    }
    let mut rows = Vec::new();
    for (key, (count, time)) in groups {
        let ms = millis(time);
        if count >= 2 && ms > 0 {
            rows.push(key.advice(count, ms));
        }
    }
    rows.sort_by_key(|row| Reverse(row.check_ms));
    rows
}

impl Key<'_> {
    fn advice(self, misses: usize, check_ms: u64) -> MissAdvice {
        let action = match self.input {
            "environment" => "Check which shell startup file or task launcher sets it on each run.",
            "tools" => "Check which setup step installs or selects the tools on each run.",
            "toolchain" => "Check the version manager and the toolchain selected in each checkout.",
            _ => "Check the project settings and any overrides supplied by the launcher.",
        };
        let first = self.first.map_or(String::new(), |name| {
            format!(" (first variable named was {name})")
        });
        let message = format!(
            "{} missed its pass {misses} times with only {} changes reported{first}. \
             The check took {} in total and may have overlapped other work. {action} \
             Keep every input that can change the result.",
            self.target,
            self.input,
            duration(check_ms),
        );
        let next = [
            "fastgate",
            "analyze",
            "reuse",
            "--project",
            self.project,
            "--target",
            self.target,
        ];
        MissAdvice {
            code: INPUT_CHANGES_CODE,
            project: self.project.into(),
            kind: self.kind.into(),
            target: self.target.into(),
            input: self.input.into(),
            first_name: self.first.map(str::to_owned),
            misses,
            check_ms,
            message,
            next: next.map(str::to_owned).to_vec(),
        }
    }
}
