//! What set the end of a run, for its report and as the one line that an agent reads.

use super::Costs;
use fastgate_analytics::commands::{Command, Records};
use fastgate_analytics::outcome;
use fastgate_base::format::duration;
use fastgate_status::chain::{Chain, Link, in_words};
use serde_json::{Value, json};

/// Work that took less than this together is not worth a look.
const WORTH_MS: u64 = 5_000;

impl Costs {
    /// The work that set the end, and the same in words. `None` where it was short, where only one
    /// work ran, which the verdict tells whole, and for a run that was stopped.
    pub(super) fn end_set_by(&self) -> Option<Value> {
        of(&self.command, &self.records)
    }
}

fn of(command: &Command, records: &Records) -> Option<Value> {
    let ran = |status: &str| status != outcome::NOT_RUN;
    let targets = command.targets.iter().filter(|t| ran(&t.status)).count();
    if targets + records.steps.len() < 2 || command.whole.as_millis() < WORTH_MS.into() {
        return None;
    }
    let run = fastgate_status::ended_run(command, records);
    told(&Chain::of(&run)?.links(&run))
}

fn told(links: &[Link<'_>]) -> Option<Value> {
    if links.iter().map(Link::ms).sum::<u64>() < WORTH_MS {
        return None;
    }
    let works: Vec<_> = links.iter().map(work).collect();
    let said = format!("{} set the end of the run", in_words(links, duration));
    Some(json!({"works": works, "text": said}))
}

fn work(link: &Link<'_>) -> Value {
    match link {
        Link::Script { name, ms } => json!({"kind": "step", "name": name, "ms": ms}),
        Link::Target { name, ms } => json!({"kind": "target", "name": name, "ms": ms}),
        Link::Build { build, ms } => json!({
            "kind": "build", "made_by": build.made_by, "packages": build.packages, "ms": ms,
        }),
    }
}

/// The line of a report that has it.
pub(crate) fn line(doc: &Value) -> Option<String> {
    let said = doc["end_set_by"]["text"].as_str()?;
    Some(crate::runview::verdict::single_line(said))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_of_a_moment_is_not_said_to_have_set_the_end() {
        let of = |ms: u64| {
            told(&[
                Link::Script {
                    name: "gen",
                    ms: 1_000,
                },
                Link::Target { name: "api", ms },
            ])
        };
        assert_eq!(of(3_999), None);
        let doc = json!({"end_set_by": of(4_000)});
        let said = "gen 1.0s, then api 4.0s set the end of the run";
        assert_eq!(line(&doc).as_deref(), Some(said));
        let works = json!([
            {"kind": "step", "name": "gen", "ms": 1_000},
            {"kind": "target", "name": "api", "ms": 4_000},
        ]);
        assert_eq!(doc["end_set_by"]["works"], works);
        assert_eq!(line(&json!({})), None);
    }
}
