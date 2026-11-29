//! Checking libtest's announced inventory and closing counts.

use super::Mode;
use crate::Reported;
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::Duration;

pub(super) enum Event {
    Open(Suite),
    Output,
    Close,
    Other,
}

#[derive(Debug)]
pub(super) enum Suite {
    Run {
        expected: u64,
        started: BTreeSet<String>,
        counts: Counts,
    },
    List(BTreeSet<String>),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    passed: u64,
    failed: u64,
    ignored: u64,
}

pub(super) enum Output {
    Case(Reported, Option<Duration>, String, Option<String>),
    Discovered(bool),
    Other,
}

pub(super) fn event(v: &Value, mode: &Mode) -> Result<Event, String> {
    use Event::*;
    match (v["type"].as_str(), v["event"].as_str(), mode) {
        (Some("suite"), Some("discovery"), Mode::Discover(_)) => {
            Ok(Open(Suite::List(BTreeSet::new())))
        }
        (Some("suite"), Some("completed"), Mode::Discover(_)) => Ok(Close),
        (Some("suite"), Some("started"), Mode::Run { .. }) => Ok(Open(Suite::Run {
            expected: count(v, "test_count")?,
            started: BTreeSet::new(),
            counts: Counts::default(),
        })),
        (Some("suite"), Some("ok" | "failed"), Mode::Run { .. }) => Ok(Close),
        (Some("test"), Some(_), _) => Ok(Output),
        (Some("suite" | "bench" | "test"), _, _) => {
            Err("libtest reported an unsupported event".into())
        }
        _ => Ok(Other),
    }
}

impl Suite {
    pub fn read(&mut self, v: &Value) -> Result<Output, String> {
        let name = name(v)?;
        match self {
            Self::Run {
                started, counts, ..
            } => run_row(started, counts, name, v),
            Self::List(cases) if v["event"] == "discovered" => {
                if !cases.insert(name.to_owned()) {
                    return Err("libtest discovered one case twice".into());
                }
                Ok(Output::Discovered(
                    v["ignore"]
                        .as_bool()
                        .ok_or("a discovered case had no ignored flag")?,
                ))
            }
            Self::List(_) => Err("libtest ran a test while listing cases".into()),
        }
    }

    pub fn close(self, v: &Value) -> Result<(), String> {
        match self {
            Self::Run {
                expected,
                started,
                counts,
            } => {
                let final_counts = Counts {
                    passed: count(v, "passed")?,
                    failed: count(v, "failed")?,
                    ignored: count(v, "ignored")?,
                };
                if !started.is_empty()
                    || counts != final_counts
                    || counts.passed + counts.failed + counts.ignored != expected
                    || count(v, "measured")? != 0
                    || (final_counts.failed == 0) != (v["event"] == "ok")
                {
                    return Err("libtest's closing counts disagree with its case results".into());
                }
            }
            Self::List(cases) => {
                if count(v, "tests")? != cases.len() as u64 || count(v, "benchmarks")? != 0 {
                    return Err("libtest's discovered case count does not match".into());
                }
            }
        }
        Ok(())
    }
}

fn run_row(
    started: &mut BTreeSet<String>,
    counts: &mut Counts,
    name: &str,
    v: &Value,
) -> Result<Output, String> {
    let reported = match v["event"].as_str() {
        Some("started") if started.insert(name.to_owned()) => return Ok(Output::Other),
        Some("timeout") if started.contains(name) => return Ok(Output::Other),
        Some("ok") => {
            counts.passed += 1;
            Reported::Passed
        }
        Some("failed") => {
            counts.failed += 1;
            Reported::Failed
        }
        Some("ignored") => {
            counts.ignored += 1;
            Reported::Skipped
        }
        _ => return Err("libtest reported an invalid case event".into()),
    };
    if !started.remove(name) && reported != Reported::Skipped {
        return Err("libtest ended a test that did not start".into());
    }
    let duration = v
        .get("exec_time")
        .map(|d| {
            d.as_f64()
                .and_then(|s| Duration::try_from_secs_f64(s).ok())
                .ok_or("libtest supplied an invalid execution time")
        })
        .transpose()?;
    let text = v["stdout"].as_str().unwrap_or_default().to_owned();
    let message = v["message"].as_str().map(str::to_owned);
    Ok(Output::Case(reported, duration, text, message))
}

pub(super) fn name(v: &Value) -> Result<&str, String> {
    v["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "libtest supplied no case name".into())
}

fn count(v: &Value, key: &str) -> Result<u64, String> {
    v[key]
        .as_u64()
        .ok_or_else(|| format!("libtest omitted the `{key}` count"))
}
