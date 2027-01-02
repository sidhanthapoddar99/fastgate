//! What went wrong in a target when no test case can say it: code that does not compile, or a tool
//! that stopped. A reader who saw only "0 cases" would have to open a log to learn the first error.

use super::{rows, verdict::single_line};
use fastgate_diag::blocked::{Blocked, Step};
use fastgate_diag::codes::run as code;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// The faults a plain-text view prints. The log holds the others.
const MOST: usize = 3;

/// One line per fault that neither the verdict line nor a failed case shows, each followed by its
/// notes when `noted`, and one line that counts the faults left out.
pub(crate) fn lines(doc: &Value, noted: bool) -> Vec<String> {
    let mut faults: Vec<_> = untold(doc).collect();
    faults.sort_by_key(|(fault, _)| killed(fault).is_none());
    let mut lines = Vec::new();
    for (fault, cause) in faults.iter().take(MOST) {
        lines.push(format!("✗ {}", text(fault, cause)));
        lines.extend(notes(fault).filter(|_| noted));
    }
    let more = faults.len().saturating_sub(MOST);
    if more > 0 {
        lines.push(format!("… {more} more error(s) in the log"));
    }
    lines
}

/// The notes of the error the verdict line names, which often hold the cause itself, such as the
/// last lines a failed template build wrote and its log's path.
pub(crate) fn verdict_notes(doc: &Value) -> Vec<String> {
    let Some(said) = said(doc) else {
        return Vec::new();
    };
    let causes = Causes::of(doc);
    rows(doc, "diagnostics")
        .find(|d| {
            let own = d["cause"].as_str().filter(|_| d["severity"] == "error");
            own.is_some_and(|own| causes.say(own) == said)
        })
        .map(|d| notes(d).collect())
        .unwrap_or_default()
}

/// A diagnostic's notes, one line each, as `fastgate` prints them under an error.
pub(crate) fn notes(diagnostic: &Value) -> impl Iterator<Item = String> + '_ {
    rows(diagnostic, "notes")
        .filter_map(Value::as_str)
        .map(|note| format!("  = note: {}", single_line(note)))
}

/// The cause the verdict line shows, when the run was not red.
fn said(doc: &Value) -> Option<&str> {
    let verdict = &doc["verdict"];
    (verdict["state"] != "red")
        .then(|| verdict["reason"].as_str())
        .flatten()
}

/// The first fault of the target `name`.
pub(crate) fn of_target(doc: &Value, name: &str) -> Option<String> {
    let named = format!("target `{name}`");
    untold(doc)
        .find(|(fault, _)| {
            fault["cause"]
                .as_str()
                .is_some_and(|cause| cause.starts_with(&named))
        })
        .map(|(fault, cause)| text(fault, &cause))
}

/// The causes of a run's errors in the words of a reader. A target that needed a step that failed
/// has no fault of its own, so its cause is that step, with all the targets it kept from running.
pub(crate) struct Causes<'a> {
    steps: Vec<Step<'a>>,
    kills: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

/// One service can stop several checks. Their individual diagnostics keep their target.
fn killed(fault: &Value) -> Option<(&str, &str)> {
    if fault["code"] != code::CANNOT_START.id {
        return None;
    }
    resource_kill(fault["cause"].as_str()?)
}

fn resource_kill(cause: &str) -> Option<(&str, &str)> {
    let (name, rest) = cause
        .strip_prefix("target ")?
        .split_once(" needs resources ")?;
    let (_, why) = rest.split_once(": ")?;
    fastgate_exec::isolation::killed_for_memory(why).then_some((name, why))
}

impl<'a> Causes<'a> {
    pub(crate) fn of(doc: &'a Value) -> Self {
        let errors = rows(doc, "diagnostics").filter(|d| d["severity"] == "error");
        let mut kills = BTreeMap::<_, BTreeSet<_>>::new();
        for (name, why) in errors.clone().filter_map(killed) {
            kills.entry(why).or_default().insert(name);
        }
        let steps = Step::all(errors.filter_map(|d| d["cause"].as_str()));
        Self { steps, kills }
    }

    pub(crate) fn say<'b>(&self, cause: &'b str) -> Cow<'b, str> {
        if let Some((_, why)) = resource_kill(cause)
            && let Some(names) = self.kills.get(why)
        {
            let names = names.iter().copied().collect::<Vec<_>>().join(", ");
            return format!("{why}. Affected checks: {names}").into();
        }
        let step = Blocked::read(cause).and_then(|blocked| {
            self.steps
                .iter()
                .find(|step| step.by.step == blocked.by.step)
        });
        step.map_or(Cow::Borrowed(cause), |step| step.to_string().into())
    }
}

/// The errors no other line shows, each with its cause. One compile error can stop several builds
/// of a target, and one step that failed all the targets that need it, so each is named once. A
/// fault without a tool's own error only sums up failed cases when there are any, except a stop:
/// it is why cases have no result, and its notes name the tests that ran. A target that the stop
/// kept from starting has no such case.
fn untold(doc: &Value) -> impl Iterator<Item = (&Value, Cow<'_, str>)> {
    let said = said(doc);
    let no_case_failed = rows(doc, "failures").next().is_none();
    let causes = Causes::of(doc);
    // A whole target's own fault names it in its cause alone, and a part's fault has its target.
    let waited = |fault: &Value, own: &str| {
        let mut left = rows(doc, "targets").filter(|row| row["state"] == "not_started");
        left.any(|row| {
            let name = row["name"].as_str().unwrap_or_default();
            fault["target"] == name || own.starts_with(&format!("`{name}`: "))
        })
    };
    let mut seen = BTreeSet::new();
    rows(doc, "diagnostics").filter_map(move |fault| {
        let tool = fault["tool_error"].as_str();
        let own = fault["cause"].as_str().unwrap_or_default();
        let cause = causes.say(own);
        // A step that failed is why its targets have no result, whatever failed beside it.
        let grouped = matches!(cause, Cow::Owned(_));
        let shown = fault["severity"] == "error"
            && (no_case_failed
                || tool.is_some()
                || grouped
                || (fault["code"] == code::INTERRUPTED.id && !waited(fault, own)))
            && said != Some(&*cause)
            && seen.insert(tool.map_or_else(|| cause.clone().into_owned(), str::to_owned));
        shown.then_some((fault, cause))
    })
}

fn text(fault: &Value, cause: &str) -> String {
    let place = place(&fault["location"]).map(|place| format!(" at {place}"));
    single_line(&format!("{cause}{}", place.unwrap_or_default()))
}

/// `file:line:column`, as far as the location says.
pub(crate) fn place(at: &Value) -> Option<String> {
    let file = at["file"].as_str()?;
    let numbers = ["line", "column"].map(|key| at[key].as_u64());
    let numbers = numbers
        .iter()
        .map_while(|number| number.map(|n| format!(":{n}")));
    Some(format!("{file}{}", numbers.collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::{Causes, code, lines, of_target, verdict_notes};
    use serde_json::{Value, json};

    fn fault(target: &str, tool: &str) -> Value {
        json!({
            "severity": "error", "code": "FG6012",
            "cause": format!("target `{target}`: Cargo failed to build the tests: {tool}"),
            "tool_error": tool,
            "location": {"file": "src/lib.rs", "line": 1, "column": 21, "key": null},
        })
    }

    fn doc(state: &str, reason: &str, faults: &[Value], failures: &[Value]) -> Value {
        json!({
            "verdict": {"state": state, "reason": reason},
            "diagnostics": faults, "failures": failures,
        })
    }

    #[test]
    fn a_stop_at_the_time_limit_is_told_beside_the_cases_with_no_result() {
        let cause = "target `x`: its process tree was killed at its time cap";
        let ran = "ran until the stop: a::hangs, for 14m02s, usually within 400ms";
        let killed = json!({
            "severity": "error", "code": fastgate_diag::codes::run::INTERRUPTED.id,
            "cause": cause, "tool_error": null, "notes": [ran],
        });
        let summed = json!({
            "severity": "error", "code": "FG6020", "tool_error": null, "notes": [],
            "cause": "target `x`: 2 case(s) were selected but have no result",
        });
        let faults = [summed.clone(), summed, killed];
        let doc = doc("could_not_run", "x", &faults, &[json!({}), json!({})]);
        let shown = lines(&doc, true);
        assert_eq!(shown, [format!("✗ {cause}"), format!("  = note: {ran}")]);
    }

    /// After Ctrl-C the failed cases come first, and no line for each target that still waited.
    #[test]
    fn a_target_that_a_stop_kept_from_starting_adds_no_line_to_the_failures() {
        let waited = |cause: &str, target: Value| {
            json!({
                "severity": "error", "code": fastgate_diag::codes::run::INTERRUPTED.id,
                "cause": cause, "tool_error": null, "notes": [], "target": target,
            })
        };
        let faults = [
            waited("`late`: not started", Value::Null),
            waited("`part`: not started", json!("split")),
        ];
        let targets = ["late", "split"].map(|name| json!({"name": name, "state": "not_started"}));
        let told = |failures: &[Value]| {
            let mut doc = doc("could_not_run", "x", &faults, failures);
            doc["targets"] = json!(targets);
            lines(&doc, true).len()
        };
        assert_eq!(told(&[json!({})]), 0);
        assert_eq!(told(&[]), 2);
    }

    #[test]
    fn a_compile_error_is_named_once_with_its_place() {
        let twice = [
            fault("x", "error[E0308]: no"),
            fault("x", "error[E0308]: no"),
        ];
        let doc = doc("red", "", &twice, &[]);
        let want =
            "target `x`: Cargo failed to build the tests: error[E0308]: no at src/lib.rs:1:21";
        assert_eq!(lines(&doc, true), [format!("✗ {want}")]);
        assert_eq!(of_target(&doc, "x").as_deref(), Some(want));
        assert_eq!(of_target(&doc, "y"), None);
    }

    #[test]
    fn what_another_line_says_is_not_repeated() {
        let plain = json!({"severity": "error", "cause": "target `x` failed"});
        let warning = json!({"severity": "warning", "cause": "slow"});
        assert!(
            lines(
                &doc("red", "", &[plain.clone(), warning], &[json!({})]),
                true
            )
            .is_empty()
        );
        let said = doc(
            "could_not_run",
            "target `x` failed",
            std::slice::from_ref(&plain),
            &[],
        );
        assert!(lines(&said, true).is_empty());
        assert_eq!(
            lines(&doc("red", "", &[plain], &[]), true),
            ["✗ target `x` failed"]
        );
    }

    #[test]
    fn a_killed_resource_comes_first_once_with_every_affected_check() {
        let mut faults = vec![fault("a", "one"), fault("b", "two"), fault("c", "three")];
        for name in ["api", "web", "api"] {
            let cause = format!(
                "target {name} needs resources db: resource `db` was killed for memory. Raise `container-memory`"
            );
            faults
                .push(json!({"severity": "error", "code": code::CANNOT_START.id, "cause": cause}));
        }
        let red = doc("red", "", &faults, &[json!({})]);
        let shown = lines(&red, true);
        assert!(shown[0].contains("killed for memory"), "{shown:?}");
        assert!(shown[0].contains("api, web"), "{shown:?}");
        assert_eq!(shown.join(" ").matches("killed for memory").count(), 1);
        assert!(shown.last().unwrap().contains("1 more"));
    }

    fn blocked(target: &str, step: &str) -> Value {
        json!({
            "severity": "error", "code": code::STEP_FAILED.id, "target": target,
            "cause": format!("target `{target}` did not run: recipe `{step}` failed; see /l/{target}.log"),
            "tool_error": null, "notes": [], "location": null,
        })
    }

    #[test]
    fn a_step_that_failed_is_told_once_and_not_as_a_fault_of_each_target() {
        let faults = ["api", "web", "e2e"].map(|target| blocked(target, "gen"));
        let red = doc("red", "", &faults, &[json!({})]);
        let told = "`gen` failed, so 3 checks did not run; see /l/api.log";
        assert_eq!(lines(&red, true), [format!("✗ {told}")]);

        let two = [&faults[..], &[blocked("docs", "seed")]].concat();
        let said = doc("could_not_run", told, &two, &[]);
        let other = "✗ `seed` failed, so 1 check did not run; see /l/docs.log";
        assert_eq!(lines(&said, true), [other]);
        assert_eq!(
            Causes::of(&said).say("target `x` failed"),
            "target `x` failed"
        );
    }

    /// A template build that failed says why only in its notes: the build's log and the last lines
    /// it wrote. The verdict line names the error, so its notes follow; a fault line's notes follow
    /// that line.
    #[test]
    fn the_notes_of_a_shown_error_follow_it() {
        let build = json!({
            "severity": "error", "code": "FG7007",
            "cause": "`sh migrate.sh` failed for schema app",
            "notes": [
                "`sh migrate.sh` exited with exit status: 3; its log is /h/db/x/templates/fgt_a.log",
                "ERROR:  permission denied to create extension \"vector\"",
            ],
        });
        let said = doc(
            "could_not_run",
            "`sh migrate.sh` failed for schema app",
            std::slice::from_ref(&build),
            &[],
        );
        let notes = [
            "  = note: `sh migrate.sh` exited with exit status: 3; its log is /h/db/x/templates/fgt_a.log",
            "  = note: ERROR:  permission denied to create extension \"vector\"",
        ];
        assert_eq!(verdict_notes(&said), notes);
        assert!(lines(&said, true).is_empty(), "the verdict line names it");
        let untold = doc("red", "", &[build], &[]);
        assert!(verdict_notes(&untold).is_empty());
        let mut shown = vec!["✗ `sh migrate.sh` failed for schema app".to_owned()];
        shown.extend(notes.map(str::to_owned));
        assert_eq!(lines(&untold, true), shown);
        assert_eq!(
            lines(&untold, false),
            shown[..1],
            "stderr prints them whole"
        );
    }

    #[test]
    fn many_faults_end_in_a_count() {
        let many: Vec<Value> = (0..5).map(|n| fault("x", &format!("error {n}"))).collect();
        let lines = lines(&doc("red", "", &many, &[]), true);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3], "… 2 more error(s) in the log");
    }
}
