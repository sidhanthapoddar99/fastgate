//! The document of a run of several kinds, in the shape that every run has: each check is a row of
//! `targets`, and `kinds` says what each kind came to.

use super::{Report, Status, rows};
use crate::frame::{emit, spec::Outcome};
use crate::runview::{failures::MAX_FAILURES, output::no_cases};
use crate::selection::step::Step;
use fastgate_base::starter::Starter;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// What a step's own report says of the step, and not of the run.
const OF_THE_STEP: [&str; 6] = [
    "lint_credit",
    "waived",
    "waived_count",
    "no_unit",
    "left_out",
    "checkers",
];

/// The same for one that the test runner wrote too.
const OF_ANY_STEP: [&str; 2] = ["older_failures", "failed_before_stop"];

/// What the frame writes, or what says something of one step alone.
const NOT_OF_THE_RUN: [&str; 11] = [
    "schema_version",
    "command",
    "ok",
    "exit_code",
    "run_id",
    "outcome",
    "no_work",
    "nothing_changed",
    "only_when_asked",
    "kinds",
    "narrowed",
];

impl Report {
    /// The document, which takes the rows with it.
    pub(super) fn document(&mut self, exit: u8) -> Value {
        let steps = self.asked().to_vec();
        let rerun = self.rerun.clone();
        let mut whole = Whole::new(&rerun);
        whole.diagnostics.append(&mut self.diagnostics);
        let no_work = self.no_work();
        let kinds: Vec<_> = (steps.iter())
            .map(|step| self.kind(*step, &mut whole))
            .collect();
        let mut doc = emit::diagnostics_envelope("run", &[], exit);
        doc["run_id"] = json!(self.id);
        doc["root"] = json!(self.root);
        doc["started_by"] = json!(Starter::of_this_process());
        doc["lease"] = json!(self.lease);
        doc["admission"] = json!(self.admission);
        doc["no_work"] = json!(no_work);
        doc["kinds"] = json!(kinds);
        if let Some(exact) = &self.exact {
            doc["exact"] = json!(exact);
        }
        if let Some(reserve) = &self.reserve {
            doc["reserve"] = reserve.clone();
        }
        for (key, judged) in self.side_checks() {
            doc[key] = judged.document.clone();
        }
        if let Some(rules) = self.inspection.as_deref_mut() {
            doc["inspect"] = inspected(rules, &mut whole.diagnostics);
        }
        let again = self.again.as_ref();
        let again = again.and_then(|again| again.borne_out(&whole.targets));
        for (key, said) in [
            (
                "always_run_reused",
                self.day_old.as_ref().map(|d| d.document()),
            ),
            ("always_run_again", again.map(|again| again.document())),
            (
                "only_when_asked",
                self.not_asked.as_ref().map(|n| n.document()),
            ),
            (
                "without_tool",
                (!self.no_tool.is_empty()).then(|| self.no_tool.document()),
            ),
            ("narrowed", self.narrowed.as_ref().map(|by| json!(by))),
        ] {
            if let Some(said) = said {
                doc[key] = said;
            }
        }
        doc["base"] = json!(self.base);
        doc["left_out"] = self.left_out(&whole.targets);
        whole.fill(&mut doc);
        doc
    }

    /// The checks without a row in `ran`, each with why it did not run.
    fn left_out(&self, ran: &[Value]) -> Value {
        let ran: BTreeSet<&str> = ran.iter().filter_map(|row| row["name"].as_str()).collect();
        let left = self.left_out.iter();
        left.filter(|(name, _)| !ran.contains(name.as_str()))
            .map(|(name, why)| json!({"target": name, "why": why}))
            .collect()
    }

    /// Why a run that passed had nothing to check, when that is so.
    fn no_work(&self) -> Option<Value> {
        let mut rows = self.asked().iter().map(|step| &self.rungs[*step]);
        if !rows.all(|row| row.status == Status::NoWork) {
            return None;
        }
        let tests = self.rungs[Step::Test].details.as_ref();
        let said = tests.map(|tests| tests["no_work"].clone());
        Some(
            said.filter(Value::is_string)
                .unwrap_or_else(|| json!("nothing_reached")),
        )
    }

    /// What the kind of `step` came to. Its rows go into `whole`.
    fn kind(&mut self, step: Step, whole: &mut Whole<'_>) -> Value {
        let row = &mut self.rungs[step];
        let mut entry = json!({
            "name": step.word(),
            "status": row.status,
            "exit_code": row.status.exit(),
            "elapsed_ms": row.elapsed_ms,
            "write_bytes": row.write_bytes,
        });
        if let Some(cpu) = row.cpu_ms {
            entry["cpu_ms"] = json!(cpu);
        }
        let mut details = row.details.take();
        if row.status == Status::NoWork
            && let Some(why) = details.as_mut().and_then(|own| own.get_mut("no_work"))
        {
            entry["no_work"] = why.take();
        }
        whole.take(step, details, &mut entry);
        let mut lines = std::mem::take(&mut row.lines);
        if entry["no_unit"] == true && !self.no_tool.names(step.name()) {
            lines.push(match entry["left_out"] == true {
                true => "`gate.without` leaves it out".to_owned(),
                false => "no boundary has it".to_owned(),
            });
        }
        entry["lines"] = json!(lines);
        entry
    }
}

/// The report of `fastgate inspect`, whose diagnostics stand with those of the run.
fn inspected(rules: &mut Outcome, diagnostics: &mut Vec<Value>) -> Value {
    let found = rules.all_diagnostics(true);
    let mut doc = emit::diagnostics_envelope("inspect", &found, rules.exit_code(true));
    diagnostics.extend(rows(&doc, "diagnostics").cloned());
    if let Some(fields) = doc.as_object_mut() {
        fields.extend(rules.take_fields());
    }
    doc["line"] = json!(rules.parts().0.trim_end());
    doc
}

/// What the steps give for the run together.
struct Whole<'r> {
    /// The command that runs one check again when its name follows.
    rerun: &'r str,
    targets: Vec<Value>,
    steps: Vec<Value>,
    failures: Vec<Value>,
    diagnostics: Vec<Value>,
    cases: Value,
    /// What the last report of the test runner says to do next.
    next: Vec<Value>,
    /// What the first step that says it says of the run.
    others: Map<String, Value>,
}

impl<'r> Whole<'r> {
    fn new(rerun: &'r str) -> Self {
        Self {
            rerun,
            targets: Vec::new(),
            steps: Vec::new(),
            failures: Vec::new(),
            diagnostics: Vec::new(),
            cases: no_cases(),
            next: Vec::new(),
            others: Map::new(),
        }
    }

    /// Takes the report of `step`. What it says of the step alone goes into `entry`.
    fn take(&mut self, step: Step, details: Option<Value>, entry: &mut Value) {
        let Some(Value::Object(mut own)) = details else {
            return;
        };
        for key in OF_ANY_STEP {
            if let Some(said) = own.remove(key) {
                entry[key] = said;
            }
        }
        let commands = own.remove("commands");
        if own.get("command").is_some_and(|name| name == "run") {
            self.run(step, own);
        } else {
            for key in OF_THE_STEP {
                if let Some(said) = own.remove(key) {
                    entry[key] = said;
                }
            }
            self.native(step, own);
        }
        if let Some(Value::Object(commands)) = commands {
            self.run(step, commands);
        }
        self.failed_before_stop(step, &entry["failed_before_stop"]);
    }

    /// What `step` told. An error names its kind, because a reader of several can't tell it.
    fn told(&mut self, step: Step, own: &mut Map<String, Value>) {
        for mut said in list(own, "diagnostics") {
            if said["severity"] == "error" {
                said["kind"] = json!(step.word());
            }
            self.diagnostics.push(said);
        }
    }

    /// The report of a run of the test runner inside this one.
    fn run(&mut self, step: Step, mut own: Map<String, Value>) {
        let of_the_step = |mut row: Value| {
            row["kind"] = json!(step.word());
            row
        };
        self.told(step, &mut own);
        let targets = list(&mut own, "targets").into_iter();
        self.targets.extend(targets.map(of_the_step));
        let steps = list(&mut own, "steps").into_iter();
        self.steps.extend(steps.map(of_the_step));
        self.failures.extend(list(&mut own, "failures"));
        self.next = list(&mut own, "next");
        own.remove("left_out");
        if let Some(cases) = own.remove("cases") {
            add(&mut self.cases, &cases);
        }
        for (key, said) in own {
            if NOT_OF_THE_RUN.contains(&key.as_str()) {
                continue;
            }
            let known = self.others.entry(key).or_insert(Value::Null);
            if known.is_null()
                || known
                    .as_u64()
                    .zip(said.as_u64())
                    .is_some_and(|(a, b)| a < b)
            {
                *known = said;
            }
        }
    }

    /// The report of the checks that fastgate runs without the test runner.
    fn native(&mut self, step: Step, mut own: Map<String, Value>) {
        self.told(step, &mut own);
        for mut unit in list(&mut own, "units") {
            let name = unit["name"].as_str().unwrap_or_default().to_owned();
            if unit["status"] == "failed" {
                let found = rows(&unit, "findings").filter(|found| found["level"] == "error");
                let found = found.map(|found| finding(&name, found, self.rerun));
                self.failures.extend(found);
            }
            unit["kind"] = json!(step.word());
            if unit["status"] == "not-run" {
                unit["status"] = json!("not_run");
            }
            if let Some(unit) = unit.as_object_mut() {
                let millis = unit.remove("millis").unwrap_or_default();
                unit.insert("wall_ms".to_owned(), millis);
            }
            self.targets.push(unit);
        }
    }

    /// The checks that are known to have failed in a worker that was stopped before it told.
    fn failed_before_stop(&mut self, step: Step, failed: &Value) {
        for failed in failed.as_array().into_iter().flatten() {
            let (name, case) = (&failed["target"], &failed["case"]);
            if !self.targets.iter().any(|row| row["name"] == *name) {
                self.targets
                    .push(json!({"name": name, "kind": step.word(), "status": "failed"}));
            }
            let name = name.as_str().unwrap_or_default();
            let case = case.as_str().filter(|case| *case != name);
            let cause = "failed before the run was stopped".to_owned();
            let failure = failure(name, case.unwrap_or_default(), None, cause, self.rerun);
            self.failures.push(failure);
        }
    }

    fn fill(mut self, doc: &mut Value) {
        let rerun = self.failures.first().map(|first| first["rerun"].clone());
        let next = rerun.map_or(self.next, |rerun| vec![rerun]);
        let cut = self.failures.len() > MAX_FAILURES;
        self.failures.truncate(MAX_FAILURES);
        let Some(fields) = doc.as_object_mut() else {
            return;
        };
        for (key, said) in self.others {
            let known = fields.entry(key).or_insert(Value::Null);
            if known.is_null() {
                *known = said;
            }
        }
        let cut = cut || fields.get("truncated").is_some_and(|cut| cut == true);
        for (key, said) in [
            ("next", json!(next)),
            ("targets", json!(self.targets)),
            ("steps", json!(self.steps)),
            ("cases", self.cases),
            ("failures", json!(self.failures)),
            ("truncated", json!(cut)),
            ("diagnostics", json!(each_once(self.diagnostics))),
        ] {
            fields.insert(key.to_owned(), said);
        }
    }
}

fn list(own: &mut Map<String, Value>, key: &str) -> Vec<Value> {
    match own.remove(key) {
        Some(Value::Array(rows)) => rows,
        _ => Vec::new(),
    }
}

/// Adds each number of `more` to the one of the same name.
fn add(all: &mut Value, more: &Value) {
    for (key, count) in more.as_object().into_iter().flatten() {
        if let Some(count) = count.as_u64() {
            all[key] = json!(all[key].as_u64().unwrap_or(0) + count);
        }
    }
}

/// Each step reads the config by itself, so a warning about the config comes from every one.
fn each_once(all: Vec<Value>) -> Vec<Value> {
    let mut once = crate::frame::repeated::Once::of(&all);
    let errors = |said: &Value| said["severity"] == "error";
    let mut told = BTreeSet::new();
    (all.into_iter())
        .filter(|said| match errors(said) {
            true => told.insert((said["rendered"].to_string(), said["target"].to_string())),
            false => once.tells(said),
        })
        .collect()
}

/// One problem that a tool found, as a failure of the check `name`.
fn finding(name: &str, found: &Value, rerun: &str) -> Value {
    let place = crate::runview::faults::place(found);
    let rule = found["rule"].as_str().unwrap_or_default();
    let message = found["message"].as_str().unwrap_or_default().to_owned();
    failure(name, rule, place, message, rerun)
}

fn failure(name: &str, case: &str, place: Option<String>, cause: String, rerun: &str) -> Value {
    json!(crate::runview::failures::Failure::told(
        (name, case),
        place,
        &cause,
        format!("{rerun} {}", crate::frame::usage_error::quote(name)),
    ))
}
