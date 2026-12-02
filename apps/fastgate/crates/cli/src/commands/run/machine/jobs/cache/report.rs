use super::super::{Driver, Failure, LeafOutcome, TargetJob, Work, output_fault, reports};
use crate::{
    commands::run::report_directory,
    frame::emit,
    runview::{
        cache::{self, Decision, Note},
        output::{self, Shown},
    },
};
use fastgate_run::session::Report;
use std::{borrow::Cow, io::Write, time::Duration};

pub(super) fn deliver(
    driver: &Driver<'_, '_>,
    work: &Work<'_>,
    plan: &TargetJob,
    hit: super::Hit,
) -> Result<LeafOutcome, Failure> {
    let dir = report_directory(driver.home, work.project, work.run_id, Some(plan))?;
    let name = &plan.target;
    let label = if hit.declared { "declared" } else { "verified" };
    let message = format!("reused a {label} passing result from run {}", hit.origin);
    let notes = [Note {
        target: name,
        decision: Decision::Hit,
        why: Cow::Borrowed(&message),
    }];
    let log = format!("{name}.log");
    dir.replace(&log, format!("{message}\n").as_bytes())
        .map_err(|why| output_fault(std::io::Error::other(why)))?;
    let mut target = output::whole_pass(name, dir.path().join(log), Duration::ZERO);
    if let Some(part) = &plan.part {
        target
            .parts
            .push(fastgate_run::session::PartReport::Result {
                name: part.clone(),
                status: target.status,
                tool: None,
                log: target.log.clone(),
                wall: Duration::ZERO,
                filterable: false,
                skipped: hit.counts.skipped,
                reason: None,
            });
    }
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
    let outcome = output::cached_outcome(&shown, hit.counts)
        .field("root", &work.loaded.root)
        .diagnostics(cache::retain(&dir, &notes));
    let outcome = if plan.part.is_some() {
        outcome.job_evidence(crate::frame::worker::JobEvidence {
            artifacts: Vec::new(),
            cache: None,
            cases: Vec::new(),
            filter_missed: false,
            reason: None,
        })
    } else {
        outcome
    };
    let printed = emit::job_result("run", Ok(outcome));
    let mut packet = rustix::fs::memfd_create(
        c"fastgate-ordinary-result",
        rustix::fs::MemfdFlags::CLOEXEC,
    )
    .map(std::fs::File::from)
    .map_err(output_fault)?;
    packet
        .write_all(printed.stdout.as_bytes())
        .map_err(output_fault)?;
    let run_id = fastgate_queue::RunId::new(work.run_id)?;
    reports::Packet::read(packet, &run_id, name, 0, Vec::new(), None, None).map(LeafOutcome::Report)
}

pub(super) fn junit(
    root: &std::path::Path,
    target: &str,
    part: Option<&str>,
    packet: &reports::Packet,
) -> Result<fastgate_observe::ordinary::InputStamp, String> {
    use fastgate_observe::{InputKind, ordinary::declared_input};
    use fastgate_run::folder::Folder;
    use std::path::Path;
    let bad = || "the retained JUnit report could not be verified".to_owned();
    let directory = packet.worker.document["run_dir"].as_str().ok_or_else(bad)?;
    let mut target_dir = Path::new(directory).join(target);
    target_dir.extend(part);
    let folder = Folder::open_private(&target_dir).map_err(|_| bad())?;
    let path = folder.path().join("report.json");
    let before = declared_input(root, path.clone(), InputKind::Content).map_err(|_| bad())?;
    let bytes = folder
        .read_bounded("report.json", 16 << 20)
        .map_err(|_| bad())?
        .ok_or_else(bad)?;
    let rows: Vec<ReportRow> = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    if rows.is_empty()
        || rows.iter().any(|row| {
            row.id.0.is_empty()
                || !matches!(
                    row.reported,
                    fastgate_run::Reported::Passed | fastgate_run::Reported::Skipped
                )
        })
        || before != declared_input(root, path, InputKind::Content).map_err(|_| bad())?
    {
        return Err(bad());
    }
    if rows.iter().any(|row| row.retry_count_unknown) {
        return Err("the JUnit report contains invalid retry metadata".into());
    }
    if rows.iter().any(|row| row.retries.is_some_and(|n| n > 0)) {
        return Err("the JUnit report contains a retry".into());
    }
    if rows.iter().any(|row| {
        row.reported == fastgate_run::Reported::Passed && row.retries != Some(0)
    }) {
        return Err("the JUnit report does not prove zero retries for every passing case".into());
    }
    Ok(before)
}

#[derive(serde::Deserialize)]
struct ReportRow {
    id: fastgate_run::CaseId,
    reported: fastgate_run::Reported,
    retries: Option<usize>,
    #[serde(default)]
    retry_count_unknown: bool,
}
