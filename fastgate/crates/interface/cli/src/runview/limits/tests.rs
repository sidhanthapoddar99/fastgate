//! Reports rendered for every fake profile: each ask under each guard the plan lets run, with the
//! limits read back as the profile's OS reports them and the evidence its unit would show. The
//! run's text and JSON are asserted here; the gate, `doctor` and `queue` use the same cells and
//! the same second golden set, which holds what Windows and macOS print, apart from the Linux
//! corpus.

use super::*;
use crate::frame::emit::{self, Printed};
use crate::frame::events::{Mode, agent_end, report_text};
use crate::runview::output::{self, Shown};
use crate::runview::{Picked, verdict};
use fastgate_exec::capabilities::{
    Asked, CapEvent, Declared, Limit, Measure, PeakKind, Planned, plan,
};
use fastgate_exec::isolation::fake::{Driver, Fault, Profile, reported};
use fastgate_exec::isolation::spec::UnitSpec;
use fastgate_exec::isolation::types::CpuClass;
use fastgate_exec::process::guard::Guard;
use fastgate_run::TargetStatus;
use fastgate_run::session::{Report, TargetReport};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;

/// One rendered cell: a profile, an ask and a guard the plan lets run, and what a report on that
/// profile's backend names about the unit.
pub(crate) struct Cell {
    pub(crate) profile: Profile,
    pub(crate) ask: &'static str,
    pub(crate) guard: Guard,
    pub(crate) declared: Declared,
    pub(crate) limits: Option<Described>,
    pub(crate) note: Option<String>,
    /// What the memory limit did to the target.
    pub(crate) cap: CapEvent,
}

impl Cell {
    /// How the target settles: one that fastgate killed over its memory budget did not run to
    /// its end, so it is not run, never passed.
    pub(crate) fn status(&self) -> TargetStatus {
        match self.cap {
            CapEvent::Policed { .. } => TargetStatus::NotRun,
            _ => TargetStatus::Passed,
        }
    }

    pub(crate) fn name(&self) -> String {
        format!("{} {} {:?}", self.profile.name(), self.ask, self.guard)
    }

    /// The scope a target's peak names on this profile.
    pub(crate) fn peak_scope(&self) -> &'static str {
        match self.declared.peak {
            (Measure::Absent, _) => "none",
            (_, kind) => kind.scope(),
        }
    }

    /// Whether the plan holds a memory limit for this cell, so its run says how it held.
    fn memory_held(&self) -> bool {
        self.limits
            .as_ref()
            .is_some_and(|limits| limits.memory != "not-asked")
    }
}

const ASKS: [&str; 6] = ["none", "memory", "soft", "swap", "cpu", "all"];

fn asked(ask: &str) -> Asked {
    let mut asked = Asked::default();
    match ask {
        "none" => {}
        "memory" => asked.memory = true,
        "soft" => asked.memory_soft = true,
        "swap" => asked.swap_off = true,
        "cpu" => asked.cpu_weight = true,
        "all" => {
            asked.memory = true;
            asked.memory_soft = true;
            asked.swap_off = true;
            asked.cpu_weight = true;
        }
        other => panic!("no ask {other}"),
    }
    asked
}

/// The unit spec a run makes for `planned`: every limit the plan holds, none it does not.
fn spec(planned: &Planned) -> UnitSpec {
    let held = |limit: &Limit<()>| !matches!(limit, Limit::NotAsked);
    let mut spec = UnitSpec::run("fixture", Instant::now() + Duration::from_secs(20));
    spec.memory = held(&planned.memory).then_some(4 * GIB);
    spec.memory_soft = held(&planned.memory_soft).then_some(3 * GIB);
    spec.swap_off = held(&planned.swap_off);
    spec.cpu = held(&planned.cpu_weight).then_some(CpuClass::Suite);
    spec
}

/// How a memory limit acted on a target of `profile` whose unit held one.
fn cap_event(profile: Profile) -> CapEvent {
    match profile {
        Profile::LinuxSystemd => CapEvent::KernelKill { count: 1 },
        Profile::LinuxGroup => CapEvent::None,
        Profile::Windows => CapEvent::ReachedDuring { bytes: 4 * GIB },
        Profile::Macos => CapEvent::Policed {
            sampled: 5 * GIB,
            budget: 4 * GIB,
        },
    }
}

/// The cell for `profile` with `faults`, asked `ask` under `guard`, or `None` when the plan
/// refuses it, so no run starts and no report names its limits.
pub(crate) fn cell(
    profile: Profile,
    faults: &[Fault],
    ask: &'static str,
    guard: Guard,
) -> Option<Cell> {
    let driver = Driver::new(profile, faults).expect("the profile shows the faults");
    let declared = driver.declared();
    let planned = plan(&declared, &asked(ask), guard).ok()?;
    let spec = spec(&planned);
    let applied = reported::applied(&driver, &spec).expect("the OS reports its limits");
    let cap = if spec.memory.is_some() {
        cap_event(profile)
    } else {
        CapEvent::None
    };
    let evidence = || reported::evidence(&driver, declared.retirement, cap.clone(), 0);
    let kind = declared.backend;
    Some(Cell {
        profile,
        ask,
        guard,
        limits: kind.limits(&applied, evidence),
        note: kind.memory_note(evidence),
        declared,
        cap,
    })
}

/// Every cell of every profile the plan lets run.
pub(crate) fn cells() -> Vec<Cell> {
    let mut cells = Vec::new();
    for profile in Profile::ALL {
        for ask in ASKS {
            for guard in [Guard::Required, Guard::Off] {
                cells.extend(cell(profile, &[], ask, guard));
            }
        }
    }
    cells
}

/// The cell the second golden set shows for `profile`: every limit asked under the guard.
pub(crate) fn shown(profile: Profile) -> Cell {
    cell(profile, &[], "all", Guard::Required).expect("every profile runs a guarded ask")
}

/// The committed schema of `name`, with the envelope bundled as `fastgate schema` bundles it.
pub(crate) fn validator(name: &str) -> jsonschema::Validator {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas/commands");
    let read = |name: &str| -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join(name)).expect("read schema"))
            .expect("schema is JSON")
    };
    let mut schema = read(name);
    let mut envelope = read("envelope.json");
    envelope.as_object_mut().expect("object").remove("$schema");
    envelope["$id"] = Value::from("envelope.json");
    if schema.get("$defs").is_none() {
        schema["$defs"] = json!({});
    }
    schema["$defs"]["envelope"] = envelope;
    jsonschema::validator_for(&schema).unwrap_or_else(|e| panic!("not a valid schema: {e}"))
}

/// Fails when `doc` does not pass the schema.
pub(crate) fn valid(schema: &jsonschema::Validator, doc: &Value, what: &str) {
    let errors: Vec<String> = schema
        .iter_errors(doc)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:#?}\n{doc:#}");
}

/// Compares `now` with the committed `tests/golden/profiles/<profile>/<file>`, or writes it
/// under `FASTGATE_WRITE_GOLDEN`.
pub(crate) fn golden(profile: Profile, file: &str, now: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/profiles")
        .join(profile.name())
        .join(file);
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the golden folder");
        std::fs::write(&path, now).expect("writing the golden file");
        return;
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} could not be read: {e}", path.display()));
    assert_eq!(now, committed, "{} changed", path.display());
}

/// Fails when a macOS report calls its policed budget a cap or a kernel level.
pub(crate) fn never_capped(cell: &Cell, text: &str) {
    if cell.profile == Profile::Macos {
        assert!(!text.contains("capped"), "{}: {text}", cell.name());
        assert!(
            !text.contains(r#""memory":"kernel""#) && !text.contains(r#""memory": "kernel""#),
            "{}: {text}",
            cell.name()
        );
    }
}

/// A run's report of one passed target, as `fastgate run` renders it: the JSON document after
/// its verdict, the agent's text and the log's text.
struct Rendered {
    doc: Value,
    agent: String,
    log: String,
}

fn target(cell: &Cell, note: Option<String>) -> TargetReport {
    TargetReport {
        reused: None,
        name: "api".into(),
        status: cell.status(),
        cases: Vec::new(),
        skipped: 0,
        diagnostics: Vec::new(),
        filter_missed: false,
        tool: None,
        filterable: true,
        build_mode: None,
        shared_build: None,
        binaries: Vec::new(),
        wall: Duration::from_millis(1_250),
        peak_bytes: (cell.peak_scope() != "none").then_some(384 << 20),
        build_placement: fastgate_run::placement::Placement::Disk("test fixture".into()),
        memory_note: note,
        writes: Err("not measured here"),
        peak_scope: cell.peak_scope(),
        busy: None,
        phases: Default::default(),
        log: "/runs/r/api.log".into(),
        parts: Vec::new(),
    }
}

fn render(cell: &Cell, limits: Option<&Described>, note: Option<String>) -> Rendered {
    let report = Report {
        no_work: None,
        targets: vec![target(cell, note)],
        filter: None,
        steps: Vec::new(),
        width: 8,
        queue: "fixture".into(),
        seen: fastgate_run::machine::Seen::default(),
        diagnostics: Vec::new(),
        stopped: None,
        limits: limits.cloned(),
    };
    let picked = Picked {
        targets: vec!["api".into()],
        header: "1 target".into(),
        left_out: Vec::new(),
        selection: None,
        base: None,
        reasons: BTreeMap::new(),
        rust_scopes: BTreeMap::new(),
    };
    let (notes, runs, sources) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let outcome = output::outcome(&Shown {
        verdict_notes: &notes,
        shadow: &Default::default(),
        explain_cache: false,
        runs: &runs,
        setting_sources: &sources,
        set_overrides: &[],
        picked: &picked,
        report: &report,
        run_id: "r",
        run_dir: Path::new("/runs/r"),
        max_output: 30,
        rerun: "fastgate run",
    })
    .field("root", "/repo");
    let exit = outcome.exit_code(true);
    let (text, fields, next) = outcome.parts();
    let mut doc: Value = serde_json::from_str(&emit::document("run", exit, fields, &[], next))
        .expect("the frame emits valid JSON");
    let mut printed = Printed {
        run_document: None,
        stdout: text.to_owned(),
        stderr: String::new(),
        exit,
        signal: None,
    };
    verdict::add(&mut printed, &mut doc, 1_250, None, Mode::Agent);
    agent_end(&mut printed, &doc, 30, None);
    Rendered {
        log: report_text(&doc),
        agent: printed.stdout,
        doc,
    }
}

fn rendered(cell: &Cell) -> Rendered {
    render(cell, cell.limits.as_ref(), cell.note.clone())
}

/// The run's JSON carries exactly the limits and note the cell's unit read back, and a backend
/// that names none prints what it printed before limits were reported.
fn carries_what_it_read(cell: &Cell, shown: &Rendered) {
    let name = cell.name();
    let limits = cell
        .limits
        .as_ref()
        .map(|limits| serde_json::to_value(limits).expect("json"));
    assert_eq!(shown.doc.get("limits"), limits.as_ref(), "{name}");
    let note = shown.doc["targets"][0].get("memory_note");
    assert_eq!(note.and_then(Value::as_str), cell.note.as_deref(), "{name}");
    if !cell.declared.backend.reports_limits() {
        assert!(cell.limits.is_none() && cell.note.is_none(), "{name}");
        let bare = render(cell, None, None);
        assert_eq!(shown.agent, bare.agent, "{name}");
        assert_eq!(shown.log, bare.log, "{name}");
        assert_eq!(shown.doc, bare.doc, "{name}");
    }
}

/// The agent's text and the log's text give the limits line and the notes just before the
/// verdict.
fn lines_come_before_the_verdict(cell: &Cell, shown: &Rendered) {
    let name = cell.name();
    let mut before: Vec<String> = cell.limits.iter().map(|l| l.line.clone()).collect();
    before.extend(cell.note.iter().map(|note| format!("note: api: {note}")));
    let green = cell.status() == TargetStatus::Passed;
    let agent: Vec<&str> = shown.agent.lines().collect();
    assert_eq!(agent[..before.len()], before, "{name}: {}", shown.agent);
    assert!(
        agent[before.len()].starts_with("fastgate run: ")
            && agent[before.len()].starts_with("fastgate run: green") == green,
        "{name}: {}",
        shown.agent
    );
    let log: Vec<&str> = shown.log.lines().collect();
    assert_eq!(log[1..=before.len()], before, "{name}: {}", shown.log);
    assert!(
        log[before.len() + 1].starts_with("verdict: ")
            && log[before.len() + 1].starts_with("verdict: green") == green,
        "{name}: {}",
        shown.log
    );
}

/// A macOS run that held a memory budget says it was enforced by killing, never that it capped.
fn says_budget(cell: &Cell) {
    let name = cell.name();
    let line = &cell.limits.as_ref().expect("policed").line;
    assert!(
        line.contains("budget") && line.contains("enforced by measuring and killing"),
        "{name}: {line}"
    );
    let capped = line
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word == "cap" || word == "capped");
    assert!(!capped, "{name}: {line}");
    let note = cell.note.as_deref().expect("a policed kill is noted");
    assert!(note.contains("killed by fastgate"), "{name}: {note}");
}

/// The honesty matrix on what a run prints: every cell's JSON carries exactly the limits its
/// unit read back, its text gives the same line before the verdict, a Linux run prints what it
/// printed before limits were reported, and a macOS run never calls its budget a cap.
#[test]
fn every_profile_reports_in_text_and_json_only_the_limits_its_unit_holds() {
    let schema = validator("run.json");
    let cells = cells();
    assert!(
        cells.len() >= 20,
        "the plan let only {} cells run",
        cells.len()
    );
    for cell in &cells {
        let shown = rendered(cell);
        valid(&schema, &shown.doc, &cell.name());
        carries_what_it_read(cell, &shown);
        lines_come_before_the_verdict(cell, &shown);
        never_capped(
            cell,
            &format!("{} {} {}", shown.agent, shown.log, shown.doc),
        );
        if cell.profile == Profile::Macos && cell.memory_held() {
            says_budget(cell);
        }
    }
    for profile in [Profile::Windows, Profile::Macos] {
        assert!(
            cells
                .iter()
                .any(|cell| cell.profile == profile && cell.limits.is_some()),
            "{profile:?} names its limits in some cell"
        );
    }
}

/// A systemd host whose manager does not delegate the CPU controller reads its CPU weight back
/// unverified. The words would say so, but a Linux run adds no line for it.
#[test]
fn a_systemd_host_without_cpu_weight_adds_no_line_to_a_run() {
    for guard in [Guard::Required, Guard::Off] {
        let driver =
            Driver::new(Profile::LinuxSystemd, &[Fault::CpuUndelegated]).expect("the fault");
        let declared = driver.declared();
        let Ok(planned) = plan(&declared, &asked("all"), guard) else {
            continue;
        };
        let spec = spec(&planned);
        let applied = reported::applied(&driver, &spec).expect("the OS reports its limits");
        if spec.cpu.is_some() {
            assert!(
                fastgate_exec::capabilities::describe(&applied, None)
                    .is_some_and(|words| words.line.contains("CPU weight unverified")),
                "{applied:?}"
            );
        }
        let cell = cell(
            Profile::LinuxSystemd,
            &[Fault::CpuUndelegated],
            "all",
            guard,
        )
        .expect("the plan runs it");
        assert_eq!(cell.limits, None);
        let shown = rendered(&cell);
        assert!(shown.doc.get("limits").is_none());
        assert!(!shown.agent.contains("limits:") && !shown.log.contains("limits:"));
        assert_eq!(shown.agent, render(&cell, None, None).agent);
    }
}

/// What Windows and macOS print for a run that asked every limit, kept as the second golden set.
#[test]
fn the_windows_and_macos_run_reports_keep_their_golden_words() {
    for profile in [Profile::Windows, Profile::Macos] {
        let cell = shown(profile);
        let shown = rendered(&cell);
        let target = &shown.doc["targets"][0];
        let now = format!(
            "--- text ---\n{}--- log ---\n{}--- json ---\n{}\n",
            shown.agent,
            shown.log,
            serde_json::to_string_pretty(&json!({
                "limits": shown.doc["limits"],
                "targets": [{
                    "name": target["name"],
                    "peak_scope": target["peak_scope"],
                    "memory_note": target["memory_note"],
                }],
            }))
            .expect("json"),
        );
        golden(profile, "run.txt", &now);
    }
}

#[test]
fn the_peak_scopes_are_the_ones_the_schema_names() {
    let schema = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas/commands/run.json"),
    )
    .expect("the run schema");
    for kind in [
        PeakKind::ChargedPages,
        PeakKind::Commit,
        PeakKind::Footprint,
        PeakKind::Resident,
    ] {
        assert!(
            schema.contains(&format!("\"{}\"", kind.scope())),
            "{kind:?}"
        );
    }
}
