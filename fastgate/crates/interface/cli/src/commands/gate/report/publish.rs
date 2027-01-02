//! What a gate prints, and the log and report it leaves for `fastgate last`.

use super::{Again, Report, Row, Status, Step, rows, timing};
use crate::fault;
use crate::frame::{
    emit::{self, Printed},
    events::{self, LogPlace},
    folder, render,
    repeated::Once,
    spec::Outcome,
};
use crate::runview::{self, costs::Costs, retained::READ_LIMIT, settle::Leaves, verdict};
use crate::warnings;
use fastgate_base::RunId;
use fastgate_base::starter::Starter;
use fastgate_diag::{Diagnostic, codes::home as code};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Place;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::Path;

/// Where a gate's log and report go, and the ID that names them.
pub(in crate::commands::gate) struct Kept {
    id: String,
    place: Result<LogPlace, String>,
}

impl Kept {
    /// `None` when the config keeps no logs.
    pub(in crate::commands::gate) fn of(
        loaded: &Loaded,
        home: &Home,
        project: &ProjectId,
        id: &RunId,
    ) -> Option<Self> {
        let id = id.to_string();
        let place = runview::log_place(loaded, home, project, &id, None, false)?;
        Some(Self { id, place })
    }

    /// Where the report goes, when it has a place.
    pub(super) fn report(&self) -> Option<&Path> {
        Some(self.place.as_ref().ok()?.report())
    }

    /// `text` holds every failure, which the printed text may cut. `tests` is the test step.
    fn save(self, mut text: String, mut doc: Value, tests: &Value) -> Result<String, String> {
        doc["run_id"] = json!(self.id);
        doc["text"] = json!(text);
        runview::failure_output::write_log(&mut text, tests);
        if emit::bounded_json_len(&doc, READ_LIMIT).is_err() {
            for rung in doc["rungs"].as_array_mut().into_iter().flatten() {
                rung["details"] = Value::Null;
            }
        }
        events::save(self.place?, text, &doc)
    }
}

impl Report {
    pub(in crate::commands::gate) fn publish(
        mut self,
        json: bool,
        warnings: Vec<Diagnostic>,
        mut leaves: Leaves,
    ) -> Outcome {
        self.add(warnings);
        let exit = self.exit();
        let mut document = self.document(exit, leaves.costs.as_ref());
        let at_root = || self.root.as_deref().map(warnings::Place::at);
        let place = self.place.take().or_else(at_root);
        let command = leaves.costs.as_ref().map(|costs| &costs.command);
        leaves.warned = Some(warnings::after(&mut document, place.as_ref(), command));
        let kept = self.kept.as_ref().and_then(Kept::report).is_some();
        let end = fault::End { kept, read: true };
        fault::add(&mut document, leaves.costs.as_ref(), end);
        if let Some(costs) = &leaves.costs {
            costs.tell_end(exit);
        }
        let last = Last {
            end: runview::costs::run_end_line(&document),
            unopened: runview::costs::run_notice_lines(&document),
            warnings: warnings::of_document(&document),
        };
        let mut text = self.text(exit, false, &last);
        let kept = self.kept.take().map(|kept| {
            let tests = self.rungs[Step::Test]
                .details
                .as_ref()
                .unwrap_or(&Value::Null);
            let whole = self.text(exit, true, &last);
            let mut saved = document.clone();
            fault::told(&mut saved);
            kept.save(whole, saved, tests)
        });
        let mut warned = None;
        match kept {
            Some(Ok(log)) if exit != 0 => {
                let _ = writeln!(text, "log: {log}");
            }
            Some(Err(why)) => {
                let why = format!("the gate's log could not be kept: {why}");
                warned = Some(render::text(&Diagnostic::warning(&code::HOME_IO, why)));
            }
            _ => {}
        }
        text.extend(fault::for_reader(&document).map(|line| line + "\n"));
        let mut errors = String::new();
        if json {
            text = serde_json::to_string_pretty(&document).expect("gate report serializes") + "\n";
        } else {
            let errors_only = |told: &&Value| told["severity"] != "warning";
            let told = self.diagnostics.iter().filter(errors_only);
            errors.extend(told.filter_map(|diag| diag["rendered"].as_str()));
        }
        errors.extend(warned);
        Outcome::supervised(Printed {
            leaves: Some(Box::new(leaves)),
            ..Printed::new(exit, text, errors)
        })
    }

    /// The report of the gate, with what names its record in `costs`.
    fn document(&mut self, exit: u8, costs: Option<&Costs>) -> Value {
        let rungs: Vec<_> = (self.rungs.iter())
            .map(|rung| {
                json!({
                    "name": rung.step.name(), "status": rung.status, "exit_code": rung.status.exit(),
                    "elapsed_ms": rung.elapsed_ms, "details": rung.details,
                })
            })
            .collect();
        let mut document = emit::diagnostics_envelope("gate", &[], exit);
        document["diagnostics"] = json!(self.diagnostics);
        if let Some(reserve) = &self.reserve {
            document["reserve"] = reserve.clone();
        }
        document["mode"] = json!(self.mode);
        document["base_ref"] = json!(self.base_ref);
        document["base"] = json!(self.base);
        document["root"] = json!(self.root);
        if let Some(costs) = costs {
            costs.describe(&mut document);
        }
        document["started_by"] = json!(Starter::of_this_process());
        if let Some(limit) = fastgate_queue::machine::limit() {
            document["cores"] = json!(limit);
        }
        if let Some(root) = &self.root {
            document["checkout"] = json!(Place::of(root));
        }
        document["lease"] = json!(self.lease);
        if let Some(exact) = &self.exact {
            document["exact"] = json!(exact);
        }
        document["rungs"] = json!(rungs);
        for (key, judged) in self.side_checks() {
            document[key] = judged.document.clone();
        }
        if let Some(rules) = &mut self.inspection {
            let diagnostics = rules.all_diagnostics(true);
            let exit = rules.exit_code(true);
            let mut doc = emit::diagnostics_envelope("inspect", &diagnostics, exit);
            doc.as_object_mut().unwrap().extend(rules.take_fields());
            doc["line"] = json!(rules.parts().0.trim_end());
            // Keep the diagnostics in JSON. The text gate shows just the inspection line.
            if let Some(all) = document["diagnostics"].as_array_mut() {
                all.extend(doc["diagnostics"].as_array().into_iter().flatten().cloned());
            }
            document["inspect"] = doc;
        }
        if let Some(day_old) = &self.day_old {
            document["always_run_reused"] = day_old.document();
        }
        if let Some(not_asked) = &self.not_asked {
            document["only_when_asked"] = not_asked.document();
        }
        if let Some(again) = self.ran_again() {
            document["always_run_again"] = again.document();
        }
        let without_unit = self.without_unit();
        if !without_unit.is_empty() {
            document["rungs_without_unit"] = json!(without_unit);
        }
        if !self.no_tool.is_empty() {
            document["without_tool"] = self.no_tool.document();
        }
        document
    }

    fn ran_again(&self) -> Option<Again> {
        self.again.as_ref()?.borne_out(self.rungs.iter())
    }

    /// With `whole`, the test step shows every failure and each step its own warnings in full, as the
    /// log of a run does.
    fn text(&self, exit: u8, whole: bool, last: &Last) -> String {
        let mut text = String::new();
        let own = |rung: &Row| match &rung.details {
            Some(tests) if whole && tests["verdict"].is_object() => events::report_text(tests),
            _ => rung.text.clone(),
        };
        let own: Vec<_> = self.rungs.iter().map(|rung| (rung, own(rung))).collect();
        let shown = own.iter().flat_map(|(rung, text)| warnings_of(rung, text));
        let mut once = Once::of(shown.map(|(warning, _)| warning));
        for (rung, own) in own {
            timing::rung(&mut text, rung);
            text.push_str(&match whole {
                true => said_once(own, rung, &mut once),
                false => without_warnings(own, rung),
            });
        }
        text.push_str(&self.no_tool.text());
        for line in self.side_checks().filter_map(|(_, j)| j.line.as_deref()) {
            let _ = writeln!(text, "{line}");
        }
        if let Some(inspection) = &self.inspection {
            text.push_str(inspection.parts().0);
        }
        if let Some(day_old) = &self.day_old {
            let _ = writeln!(text, "{}", day_old.text());
        }
        if let Some(not_asked) = &self.not_asked {
            let _ = writeln!(text, "{}", not_asked.text());
        }
        if let Some(again) = self.ran_again() {
            let _ = writeln!(text, "{}", again.text());
        }
        for line in last.end.iter().chain(&last.unopened) {
            let _ = writeln!(text, "{line}");
        }
        if exit == 0
            && let Some(line) = self.tests_ran()
        {
            let _ = writeln!(text, "{line}");
        }
        for line in &last.warnings {
            let _ = writeln!(text, "{line}");
        }
        let verdict = match exit {
            0 => "passed",
            1 => "failed",
            2 => "did not start, because its config does not load",
            130 => "was interrupted",
            _ => "could not run in full",
        };
        let missing = self.without_unit_text();
        let untested = self.untested().filter(|_| exit == 0);
        let why = untested.map(|why| format!(": {why}, so no test ran"));
        let why = why.unwrap_or_default();
        let checkout = self.root.as_deref().map(|root| {
            let named = format!(" · in {}", Place::of(root));
            verdict::single_line(&named)
        });
        let checkout = checkout.unwrap_or_default();
        let compilers = self.other_rust.iter().map(|words| format!(" · {words}"));
        let compilers: String = compilers.collect();
        let _ = writeln!(
            text,
            "fastgate gate {verdict}{missing}{why} (exit {exit}){compilers}{checkout}"
        );
        if untested.is_some() {
            let _ = writeln!(
                text,
                "next: {} runs every check, {} checks what the branch changed",
                folder::command("fastgate gate --all"),
                folder::command("fastgate gate --delta <ref>"),
            );
        }
        text
    }

    /// Only the test rung contributes, and a skipped case is outside its passed count.
    fn tests_ran(&self) -> Option<String> {
        use crate::runview::model::human::count;

        let tests = self.rungs[Step::Test].details.as_ref()?;
        let passed = tests["cases"]["passed"].as_u64()?;
        let reused = rows(tests, "targets").map(runview::reused::cases).sum();
        let ran = passed.checked_sub(reused)?;
        let noun = if ran == 1 { "test" } else { "tests" };
        let mut line = format!("{} {noun} ran", count(ran as usize));
        if reused > 0 {
            let _ = write!(line, ", {} reused", count(reused as usize));
        }
        Some(line)
    }

    /// Why the test step had nothing to do.
    fn untested(&self) -> Option<&'static str> {
        let tests = Some(&self.rungs[Step::Test]).filter(|row| row.status == Status::NoWork)?;
        Some(match tests.details.as_ref()?["nothing_changed"].as_bool() {
            Some(true) => "nothing changed",
            _ => "no change needs a test",
        })
    }

    /// The verdict line's part for the rungs that checked nothing: those `gate.without` leaves
    /// out, and those that no boundary has a check for, unless a line of its own tells their code.
    fn without_unit_text(&self) -> String {
        let (left_out, missing): (Vec<_>, Vec<_>) = (self.rungs.iter())
            .filter(|row| no_unit(row) && !self.no_tool.names(row.step.name()))
            .partition(|row| row.details.as_ref().is_some_and(|d| d["left_out"] == true));
        let names = |rungs: Vec<&Row>| {
            let names = rungs.into_iter().map(|row| row.step.name());
            names.collect::<Vec<_>>().join(" and ")
        };
        let mut text = String::new();
        if !missing.is_empty() {
            let _ = write!(text, ", without {}: no boundary has it", names(missing));
        }
        if !left_out.is_empty() {
            let _ = write!(
                text,
                ", without {}: `gate.without` leaves it out",
                names(left_out)
            );
        }
        text
    }

    /// The rungs that checked nothing because the config has no unit for them.
    fn without_unit(&self) -> Vec<&'static str> {
        let rungs = self.rungs.iter().filter(|row| no_unit(row));
        rungs.map(|row| row.step.name()).collect()
    }
}

/// The lines between the steps and the verdict.
#[derive(Default)]
struct Last {
    /// What set the end of the gate.
    end: Option<String>,
    unopened: Vec<String>,
    /// The block of the open warnings.
    warnings: Vec<String>,
}

/// Whether a rung checked nothing because the config has no unit for it.
fn no_unit(row: &Row) -> bool {
    row.details
        .as_ref()
        .is_some_and(|said| said["no_unit"] == true)
}

/// The warnings of `rung` and of its command units that stand in `text`, each with its words there.
fn warnings_of<'a>(rung: &'a Row, text: &str) -> impl Iterator<Item = (&'a Value, &'a str)> {
    let parts = rung.details.iter().flat_map(|own| [own, &own["commands"]]);
    let all = parts.flat_map(|part| rows(part, "diagnostics"));
    all.filter(|entry| entry["severity"] == "warning")
        .filter_map(|warning| Some((warning, warning["rendered"].as_str()?)))
        .filter(|(_, told)| text.contains(*told))
}

/// `text` of a rung without its warnings, which stand together before the verdict.
fn without_warnings(mut text: String, rung: &Row) -> String {
    let shown: Vec<_> = warnings_of(rung, &text).map(|(_, told)| told).collect();
    for told in shown {
        text = text.replacen(told, "", 1);
    }
    text
}

/// `text` of a rung without the warnings that another rung gives word for word, and without a wait
/// that another one knows to be longer. Each rung reads the config by itself, so a warning about the
/// config would stand under every one of them.
fn said_once(mut text: String, rung: &Row, once: &mut Once) -> String {
    let shown: Vec<_> = warnings_of(rung, &text).collect();
    for (warning, told) in shown {
        if !once.tells(warning) {
            text = text.replacen(told, "", 1);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::super::super::plan::Mode;
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_green_gate_counts_fresh_and_reused_tests_apart() {
        let mut report = Report::new(&Mode::All);
        let details = json!({
            "cases": {"passed": 13, "skipped": 1},
            "targets": [
                {"reused": {"origin": "r", "passed": 3}, "parts": [
                    {"reused": {"origin": "r", "passed": 3}}
                ]},
                {"parts": [{"reused": {"origin": "s", "passed": 2}}]},
                {"cached_by_go": {"cases": 1}},
                {"reused_program_cases": 1}
            ]
        });
        report.rungs.tell(Row::new(
            Step::Test,
            Status::Passed,
            Duration::ZERO,
            Some(details),
            String::new(),
        ));
        let text = report.text(0, false, &Last::default());
        assert_eq!(text.matches("6 tests ran, 7 reused").count(), 1, "{text}");
        assert!(text.contains("1 skipped"), "{text}");
        assert!(
            !report
                .text(1, false, &Last::default())
                .contains("tests ran")
        );
    }

    /// The verdict line of a person says why a rung checked nothing, and tells what was left out on
    /// purpose from what the config lacks.
    #[test]
    fn the_verdict_line_names_the_rungs_without_a_unit_and_why() {
        let missing = "no boundary has it";
        let left = "`gate.without` leaves it out";
        for (rungs, exit, said) in [
            (
                [Some(false), Some(false)],
                3,
                format!("could not run in full, without lint and typecheck: {missing} (exit 3)"),
            ),
            (
                [Some(true), Some(true)],
                0,
                format!("passed, without lint and typecheck: {left} (exit 0)"),
            ),
            (
                [Some(true), Some(false)],
                3,
                format!(
                    "could not run in full, without typecheck: {missing}, without lint: {left} (exit 3)"
                ),
            ),
            ([None, None], 0, "passed (exit 0)".to_owned()),
        ] {
            let mut report = Report::new(&Mode::All);
            for (step, left_out) in Step::ALL.into_iter().zip(rungs) {
                let details = left_out
                    .map(|left_out| serde_json::json!({"no_unit": true, "left_out": left_out}));
                let (status, none) = (Status::NoWork, Duration::ZERO);
                let row = Row::new(step, status, none, details, String::new());
                report.rungs.tell(row);
            }
            let text = report.text(exit, false, &Last::default());
            let line = format!("fastgate gate {said}");
            assert!(text.contains(&line), "{line} in {text}");
        }
    }
}
