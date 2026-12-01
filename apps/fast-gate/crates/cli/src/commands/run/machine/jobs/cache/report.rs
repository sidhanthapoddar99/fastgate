use super::super::{Driver, Failure, LeafOutcome, TargetJob, Work, output_fault, reports};
use crate::{
    commands::run::report_directory,
    frame::{emit, spec::Exit},
    runview::{
        cache::{self, Decision, Note},
        output::{self, Shown},
    },
};
use fast_gate_cache::Unkeyable;
use fast_gate_diag::{
    Diagnostic,
    codes::{home, run},
};
use fast_gate_run::{
    CaseId, CaseResult, CaseStatus, Reported, TargetStatus, Why,
    builds::Placement,
    session::{Report, TargetReport},
    verdict::Judged,
};
use std::{io::Write, time::Duration};

pub(super) struct Result {
    pub decision: Decision,
    pub why: &'static str,
    pub exit: u8,
    pub payload_status: Option<i32>,
    pub wall_ms: u64,
    pub ran: bool,
    pub fallback: bool,
    pub output: Vec<u8>,
}

impl Result {
    pub(super) fn hit(pass: fast_gate_cache::Pass) -> Self {
        Self {
            decision: Decision::Hit,
            why: "reused a verified passing result",
            exit: 0,
            payload_status: None,
            wall_ms: pass.wall_ms.unwrap_or_default(),
            ran: false,
            fallback: false,
            output: Vec::new(),
        }
    }

    pub(super) fn retry() -> Self {
        Self {
            decision: Decision::Unkeyable,
            why: "the checkout could not be revalidated",
            exit: 3,
            payload_status: None,
            wall_ms: 0,
            ran: false,
            fallback: true,
            output: Vec::new(),
        }
    }
}

pub(super) fn deliver(
    driver: &Driver<'_, '_>,
    work: &Work<'_>,
    plan: &TargetJob,
    result: Result,
    retire_error: Option<Unkeyable>,
) -> std::result::Result<LeafOutcome, Failure> {
    let dir = report_directory(driver.home, work.project, work.run_id, Some(plan))?;
    let name = &plan.target;
    let notes = [Note {
        target: name,
        decision: result.decision,
        why: result.why,
    }];
    let diagnostic = match result.exit {
        1 => Some(Diagnostic::error(
            &run::TARGET_FAILED,
            format!(
                "the protected command for {name} exited with status {}",
                result.payload_status.unwrap_or(1),
            ),
        )),
        3 => Some(Diagnostic::error(
            &run::CANNOT_START,
            "the protected command did not provide a settled verdict",
        )),
        _ => None,
    };
    let log = format!("{name}.log");
    let masked = fast_gate_run::session::run_redactor(&work.loaded.config, work.filter)
        .apply(&String::from_utf8_lossy(&result.output));
    let log_text = if result.ran {
        "protected command retired\n"
    } else {
        "reused protected pass\n"
    };
    let log_text = format!("{log_text}{masked}");
    dir.replace(&log, log_text.as_bytes())
        .map_err(|why| output_fault(std::io::Error::other(why)))?;
    let target = TargetReport {
        name: name.to_owned(),
        status: match result.exit {
            0 => TargetStatus::Passed,
            1 => TargetStatus::Failed,
            _ => TargetStatus::NotRun,
        },
        cases: vec![case(name, &result, masked)],
        skipped: 0,
        diagnostics: diagnostic.clone().into_iter().collect(),
        filter_missed: false,
        tool: None,
        filterable: false,
        wall: Duration::from_millis(if result.ran { result.wall_ms } else { 0 }),
        peak_bytes: None,
        peak_scope: "none",
        busy: None,
        build_placement: Placement::Disk("a command has no build placement".into()),
        writes: Err("not sampled"),
        log: dir.path().join(log),
        parts: Vec::new(),
        observations: Vec::new(),
    };
    let report = Report {
        no_work: None,
        targets: vec![target],
        filter: None,
        steps: Vec::new(),
        width: u32::from(result.ran),
        queue: "machine".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
    };
    let args = work.matches.expect("a protected command has run arguments");
    let shown = Shown {
        cache_notes: &notes,
        explain_cache: args.get_flag("why"),
        picked: work.picked,
        report: &report,
        run_id: work.run_id,
        run_dir: dir.path(),
        max_output: args.get_one::<usize>("max-output").copied().unwrap_or(30),
        quiet: args.get_flag("quiet"),
        rerun: work.rerun,
    };
    let warnings = retire_error.map(|why| Diagnostic::warning(&home::HOME_IO, why.0));
    let outcome = output::outcome(&shown)
        .field("root", &work.loaded.root)
        .diagnostics(diagnostic)
        .diagnostics(cache::retain(&dir, &notes))
        .diagnostics(warnings)
        .exit(exit(result.exit));
    let printed = emit::job_result("run", Ok(outcome));
    let mut packet = rustix::fs::memfd_create(
        c"fast-gate-protected-result",
        rustix::fs::MemfdFlags::CLOEXEC,
    )
    .map(std::fs::File::from)
    .map_err(output_fault)?;
    packet
        .write_all(printed.stdout.as_bytes())
        .map_err(output_fault)?;
    let run_id = fast_gate_queue::RunId::new(work.run_id)?;
    reports::Packet::read(packet, &run_id, name, result.exit, Vec::new(), None, None)
        .map(LeafOutcome::Report)
}

fn case(name: &str, result: &Result, output: String) -> Judged {
    let (reported, status, why) = match result.exit {
        0 => (Reported::Passed, CaseStatus::Passed, None),
        1 => (Reported::Failed, CaseStatus::Failed, Some(Why::Failed)),
        _ => (Reported::Failed, CaseStatus::Unjudged, Some(Why::NoResult)),
    };
    Judged {
        case_key: None,
        status,
        why,
        result: CaseResult {
            id: CaseId(name.into()),
            reported,
            duration: result.ran.then(|| Duration::from_millis(result.wall_ms)),
            output,
            message: None,
            earlier: Vec::new(),
            whole: true,
        },
    }
}

fn exit(code: u8) -> Exit {
    match code {
        0 => Exit::Passed,
        1 => Exit::Failed,
        130 => Exit::Interrupted,
        _ => Exit::CouldNotRun,
    }
}
