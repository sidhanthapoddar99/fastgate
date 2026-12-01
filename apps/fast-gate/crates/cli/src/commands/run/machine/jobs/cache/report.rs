use super::super::{Driver, Failure, LeafOutcome, TargetJob, Work, output_fault, reports};
use crate::{
    commands::run::report_directory,
    frame::emit,
    runview::{
        cache::{self, Decision, Note},
        output::{self, Shown},
    },
};
use fast_gate_run::session::Report;
use std::{borrow::Cow, io::Write, time::Duration};

pub(super) fn deliver(
    driver: &Driver<'_, '_>,
    work: &Work<'_>,
    plan: &TargetJob,
    origin: &str,
    declared: bool,
) -> Result<LeafOutcome, Failure> {
    let dir = report_directory(driver.home, work.project, work.run_id, Some(plan))?;
    let name = &plan.target;
    let label = if declared { "declared" } else { "verified" };
    let message = format!("reused a {label} passing result from run {origin}");
    let notes = [Note {
        target: name,
        decision: Decision::Hit,
        why: Cow::Borrowed(&message),
    }];
    let log = format!("{name}.log");
    dir.replace(&log, format!("{message}\n").as_bytes())
        .map_err(|why| output_fault(std::io::Error::other(why)))?;
    let target = output::whole_pass(name, dir.path().join(log), Duration::ZERO);
    let report = Report {
        no_work: None,
        targets: vec![target],
        filter: None,
        steps: Vec::new(),
        width: 0,
        queue: "machine".into(),
        seen: Default::default(),
        diagnostics: Vec::new(),
        stopped: None,
    };
    let args = work.matches.expect("a reused result has run arguments");
    let shown = Shown {
        cache_notes: &notes,
        explain_cache: true,
        picked: work.picked,
        report: &report,
        run_id: work.run_id,
        run_dir: dir.path(),
        max_output: args.get_one::<usize>("max-output").copied().unwrap_or(30),
        quiet: args.get_flag("quiet"),
        rerun: work.rerun,
    };
    let outcome = output::outcome(&shown)
        .field("root", &work.loaded.root)
        .diagnostics(cache::retain(&dir, &notes));
    let printed = emit::job_result("run", Ok(outcome));
    let mut packet = rustix::fs::memfd_create(
        c"fast-gate-ordinary-result",
        rustix::fs::MemfdFlags::CLOEXEC,
    )
    .map(std::fs::File::from)
    .map_err(output_fault)?;
    packet
        .write_all(printed.stdout.as_bytes())
        .map_err(output_fault)?;
    let run_id = fast_gate_queue::RunId::new(work.run_id)?;
    reports::Packet::read(packet, &run_id, name, 0, Vec::new(), None, None).map(LeafOutcome::Report)
}
