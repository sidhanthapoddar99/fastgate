//! What set the end of a run, for its report and as the one line that an agent reads.

use super::Costs;
use fastgate_analytics::commands::{Command, Records};
use fastgate_analytics::outcome;
use fastgate_base::format::duration;
use fastgate_base::widths::Widths;
use fastgate_status::chain::{Chain, Link, in_words};
use serde::Deserialize;
use serde_json::{Value, json};

/// Work that took less than this together is not worth a look.
const WORTH_MS: u64 = 5_000;

/// Critical-path time lost to unopened recipe changes before printing a hint at run end.
const LOST_UNOPENED_MS: u64 = 10_000;

impl Costs {
    /// A planned check can reuse its pass or run only part of a group. Count fresh results only.
    pub(super) fn wide_selection(&self) -> Option<String> {
        let hint = self.origin.wide.as_ref()?;
        if self.origin.filter.is_some() || self.command.exit > 1 {
            return None;
        }
        let mut tests = self
            .command
            .targets
            .iter()
            .filter(|target| target.kind == "test");
        let target = tests.find(|target| target.target == hint.target)?;
        let cases = target.cases.as_ref()?;
        let count = cases.passed.saturating_add(cases.failed);
        (count > 1 && cases.not_run == 0).then(|| format!("{count} tests ran. {}", hint.reason))
    }

    /// Use the measured admission and build-folder stages, as in the stored command.
    /// The queue's sample timestamps also include setup before the wait.
    pub(super) fn queue_wait(&self) -> Option<Value> {
        let ms = self.command.parts.as_ref().ok()?.waited.as_millis();
        (ms >= WORTH_MS.into()).then(|| json!({"ms": ms, "kind": self.command.wait_kind}))
    }

    /// The work that set the end, and the same in words. `None` where it was short, where only one
    /// work ran, which the verdict tells whole, and for a run that was stopped.
    pub(super) fn end_set_by(&self) -> Option<Value> {
        of(&self.command, &self.records)
    }

    /// Recipes whose unopened file changes cost this run strictly more than 10 s on the critical
    /// path. Returns `None` immediately when no target recorded a recipe rerun cause.
    pub(super) fn unopened_recipes(&self) -> Option<Value> {
        unopened_of(&self.command)
    }
}

fn unopened_of(command: &Command) -> Option<Value> {
    if !command.targets.iter().any(|t| t.rerun_cause.is_some()) {
        return None;
    }
    let causes: Vec<_> = fastgate_analyze::unopened_causes(&[command])
        .into_iter()
        .filter(|c| c.wall_ms > LOST_UNOPENED_MS)
        .collect();
    if causes.is_empty() {
        return None;
    }
    let lines: Vec<String> = causes.iter().map(format_unopened_line).collect();
    Some(json!({"causes": causes, "lines": lines}))
}

fn format_unopened_line(cause: &fastgate_analyze::UnopenedCause) -> String {
    let groups: Vec<&str> = cause.targets.iter().map(|t| t.target.as_str()).collect();
    let lost = duration(cause.wall_ms);
    let base = format!(
        "recipe `{}` made {} run again ({lost}) without opening the changed files",
        cause.recipe,
        groups.join(", ")
    );
    if cause.recommendation.is_empty() {
        base
    } else {
        format!("{base}. {}", cause.recommendation)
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

/// The gate prints the same closing lines on screen and in its log. The last line of a run has its
/// threads, and a gate has no such line.
pub(crate) fn line(doc: &Value) -> Option<String> {
    let threads = threads_text(doc).map(|text| text.replacen("threads", "threads:", 1));
    let lines = [chain_line(doc), queue_wait_line(doc), threads];
    let lines: Vec<String> = lines.into_iter().flatten().collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// `threads 4 to 12 of 28, 71% used`: the fewest and the most that the command was allowed, the
/// most it could ever get, and the part of what it was allowed that worked, over its whole time.
/// `None` when nobody knows what it was allowed, as in a run inside another run.
pub(crate) fn threads_text(doc: &Value) -> Option<String> {
    let allowed = doc["threads_allowed"].as_f64().filter(|n| *n > 0.0)?;
    let widths = Widths::deserialize(&doc["widths"]).ok()?;
    let (least, most) = widths.least_and_most()?;
    let mut text = match least == most {
        true => format!("threads {most}"),
        false => format!("threads {least} to {most}"),
    };
    if let Some(maximum) = doc["threads_maximum"].as_u64() {
        text.push_str(&format!(" of {maximum}"));
    }
    if let Some(used) = doc["threads_used"].as_f64() {
        text.push_str(&format!(", {:.0}% used", used / allowed * 100.0));
    }
    Some(text)
}

pub(crate) fn queue_wait_line(doc: &Value) -> Option<String> {
    let wait = &doc["queue_wait"];
    let time = duration(wait["ms"].as_u64()?);
    let why = wait["kind"]
        .as_str()
        .and_then(fastgate_status::wait::for_what)
        .unwrap_or("in line");
    Some(format!("waited {time} {why}"))
}

/// The critical path, when it was measured.
pub(crate) fn chain_line(doc: &Value) -> Option<String> {
    let said = doc["end_set_by"]["text"].as_str()?;
    Some(crate::runview::verdict::single_line(said))
}

/// Run-end notices supported by the history or the recipe report.
pub(crate) fn notice_lines(doc: &Value) -> Vec<String> {
    doc["previous_pass"]
        .as_str()
        .into_iter()
        .chain(doc["wide_selection"].as_str())
        .chain(
            doc["unopened_recipes"]["lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str),
        )
        .map(crate::runview::verdict::single_line)
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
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

    /// A run that had 4 threads for 30 s and 12 for 60 s, of at most 28.
    fn grown() -> Value {
        let entry = |kind: &str, at_ms: u64, threads: u32| {
            json!({
                "kind": kind, "at_ms": at_ms, "threads": threads,
                "memory_bytes": 1, "queue_saw": null,
            })
        };
        let entries = [entry("started", 0, 4), entry("changed", 30_000, 12)];
        json!({
            "widths": {"entries": entries, "left_out": 0},
            "threads_used": 6.62, "threads_allowed": 9.33, "threads_maximum": 28,
        })
    }

    #[test]
    fn the_threads_of_a_command_are_what_it_was_allowed_and_the_part_that_it_used() {
        let mut doc = grown();
        let text = |doc: &Value| threads_text(doc);
        let said = "threads 4 to 12 of 28, 71% used";
        assert_eq!(text(&doc).as_deref(), Some(said));
        assert_eq!(
            line(&doc).as_deref(),
            Some("threads: 4 to 12 of 28, 71% used"),
            "in a gate"
        );
        // A target was not measured, as the lint of a gate.
        doc["threads_used"] = Value::Null;
        assert_eq!(text(&doc).as_deref(), Some("threads 4 to 12 of 28"));
        doc["threads_maximum"] = Value::Null;
        assert_eq!(text(&doc).as_deref(), Some("threads 4 to 12"));
        let same = [doc["widths"]["entries"][0].clone()];
        doc["widths"]["entries"] = json!(same);
        assert_eq!(text(&doc).as_deref(), Some("threads 4"));
        // Nobody knows each change, as in a run inside another one or an old record.
        doc["threads_allowed"] = Value::Null;
        assert_eq!(text(&doc), None);
        assert_eq!(text(&json!({})), None);
    }

    pub(crate) fn sample_unopened_command(ms: u64) -> Command {
        use fastgate_analytics::commands::{Busy, Cases, Held, Parts, Phases, TargetCost, Waits};
        use fastgate_base::rerun_cause::{RecipeCause, RerunCause};
        use fastgate_base::starter::Starter;
        use std::time::Duration;
        let whole = Duration::from_millis(ms);
        let rc = RecipeCause {
            recipe: "sync".into(),
            changed: vec!["copy/other/a.txt".into()],
            changed_count: 1,
            opened_dirs: vec!["copy/used".into()],
            unopened_proven: true,
            build_known: true,
            only_recipe_changed: true,
            ..RecipeCause::default()
        };
        let target = TargetCost {
            kind: "test".into(),
            target: "web.tests".into(),
            status: outcome::PASSED.into(),
            span: Some((Duration::ZERO, whole)),
            wall: whole,
            cases: Some(Cases::default()),
            writes: Err("not measured".into()),
            cpu: Ok(Busy {
                cpu: whole,
                waiting: None,
            }),
            phases: Ok(Phases::default()),
            waits: Waits {
                others: Some(Duration::ZERO),
            },
            held: Held::default(),
            why_ran: None,
            ram_bytes: None,
            ram_skipped: None,
            rebuilt: Vec::new(),
            rerun_cause: Some(RerunCause { recipes: vec![rc] }),
            placement: None,
            peak_bytes: None,
            average_bytes: None,
            log: None,
        };
        Command {
            id: "r1".into(),
            short_id: Some("s1".into()),
            project: "p".into(),
            started_ms: 1_000,
            saved_ms: None,
            uncommitted: None,
            command: "run".into(),
            args: None,
            started_by: Starter::Unknown,
            worktree: "/w".into(),
            commit: None,
            filter: None,
            fastgate: "0.9.2".into(),
            report: None,
            exit: 0,
            whole,
            parts: Ok(Parts {
                waited: Duration::ZERO,
                ready: Duration::ZERO,
                built: Duration::ZERO,
                tested: whole,
                finished: Duration::ZERO,
            }),
            wait_reason: None,
            wait_kind: None,
            edited: None,
            grant_bytes: None,
            grant_threads: Some(4),
            widths: None,
            targets: vec![target],
            reused: Vec::new(),
            units: Vec::new(),
            failures: Vec::new(),
            graph: None,
        }
    }

    #[test]
    fn unopened_recipe_hint_appears_only_above_ten_seconds() {
        assert_eq!(unopened_of(&sample_unopened_command(10_000)), None);
        let doc = json!({"unopened_recipes": unopened_of(&sample_unopened_command(10_001))});
        let lines = notice_lines(&doc);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("recipe `sync`"), "{}", lines[0]);
        assert!(lines[0].contains("reads: ['copy/used/**']"), "{}", lines[0]);
    }
}
