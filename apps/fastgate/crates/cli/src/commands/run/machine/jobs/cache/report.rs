//! A hit's run document, built in memory, and the worker's delivery of it.

use super::super::{Driver, Failure, LeafOutcome, TargetJob, Work, output_fault, reports};
use super::lookup::Credit;
use crate::{
    commands::run::report_directory,
    frame::{emit, spec::Outcome},
    runview::{
        cache,
        output::{self, Shown},
    },
};
use fastgate_run::session::Report;
use std::{io::Write, path::Path, time::Duration};

impl Credit {
    /// The run document for this target, as its worker reports a hit. `run_dir` names where the
    /// caller keeps the run's files; this builds the document only and writes nothing.
    pub(in crate::commands::run) fn outcome(
        &self,
        work: &Work<'_>,
        run_dir: &Path,
        part: Option<&str>,
    ) -> Outcome {
        let notes = [self.note()];
        let report = self.report(run_dir, part);
        let shown = Shown {
            cache_notes: &notes,
            explain_cache: true,
            picked: work.picked,
            report: &report,
            run_id: work.run_id,
            run_dir,
            max_output: work
                .matches
                .and_then(|args| args.get_one::<usize>("max-output").copied())
                .unwrap_or(30),
            quiet: work
                .matches
                .map_or(work.quiet, |args| args.get_flag("quiet")),
            rerun: work.rerun,
        };
        output::cached_outcome(&shown, self.counts).field("root", &work.loaded.root)
    }

    /// One passed whole target, with the part the worker was asked for.
    fn report(&self, run_dir: &Path, part: Option<&str>) -> Report {
        let mut target = output::whole_pass(
            &self.target,
            run_dir.join(format!("{}.log", self.target)),
            Duration::ZERO,
        );
        if let Some(part) = part {
            target
                .parts
                .push(fastgate_run::session::PartReport::Result {
                    name: part.into(),
                    status: target.status,
                    tool: None,
                    log: target.log.clone(),
                    wall: Duration::ZERO,
                    filterable: false,
                    skipped: self.counts.skipped,
                    reason: None,
                });
        }
        Report {
            no_work: None,
            targets: vec![target],
            filter: None,
            steps: Vec::new(),
            width: 0,
            queue: "machine".into(),
            seen: Default::default(),
            diagnostics: Vec::new(),
            stopped: None,
        }
    }
}

pub(super) fn group_outcome(work: &Work<'_>, root: &Path, credits: &[Credit]) -> Outcome {
    let first = &credits[0];
    let dir = if credits.iter().all(|credit| credit.origin == first.origin) {
        root.join(&first.origin)
    } else {
        root.to_owned()
    };
    let mut report = first.report(&dir, None);
    report.targets = credits
        .iter()
        .map(|credit| {
            output::whole_pass(
                &credit.target,
                root.join(&credit.origin)
                    .join(format!("{}.log", credit.target)),
                Duration::ZERO,
            )
        })
        .collect();
    let notes: Vec<_> = credits.iter().map(Credit::note).collect();
    let shown = Shown {
        cache_notes: &notes,
        explain_cache: true,
        picked: work.picked,
        report: &report,
        run_id: work.run_id,
        run_dir: &dir,
        max_output: work
            .matches
            .and_then(|args| args.get_one::<usize>("max-output").copied())
            .unwrap_or(30),
        quiet: work.quiet,
        rerun: work.rerun,
    };
    output::cached_group(&shown, credits.iter().map(|credit| credit.counts))
        .field("root", &work.loaded.root)
}

/// Keep the hit's log and cache row in the run's own folder, then report it as the job's result.
pub(super) fn deliver(
    driver: &Driver<'_, '_, '_>,
    work: &Work<'_>,
    plan: &TargetJob,
    credit: &Credit,
) -> Result<LeafOutcome, Failure> {
    if credit.tree.is_some() {
        let origin = driver
            .home
            .path(fastgate_home::Area::Runs)
            .join(work.project.folder_name())
            .join(&credit.origin);
        return packet(
            work,
            plan,
            credit.outcome(work, &origin, plan.part.as_deref()),
        );
    }
    let dir = report_directory(driver.home, work.project, work.run_id, Some(plan))?;
    let notes = [credit.note()];
    dir.replace(
        &format!("{}.log", plan.target),
        format!("{}\n", notes[0].why).as_bytes(),
    )
    .map_err(|why| output_fault(std::io::Error::other(why)))?;
    let outcome = credit
        .outcome(work, dir.path(), plan.part.as_deref())
        .diagnostics(cache::retain(&dir, &notes));
    let outcome = if plan.part.is_some() {
        outcome.job_evidence(crate::frame::worker::JobEvidence {
            artifacts: Vec::new(),
            applied_subset: None,
            subset_cases: Vec::new(),
            file_failures: Vec::new(),
            cache: None,
            cases: Vec::new(),
            filter_missed: false,
            reason: None,
        })
    } else {
        outcome
    };
    packet(work, plan, outcome)
}

fn packet(work: &Work<'_>, plan: &TargetJob, outcome: Outcome) -> Result<LeafOutcome, Failure> {
    let printed = emit::job_result("run", Ok(outcome));
    let mut packet =
        rustix::fs::memfd_create(c"fastgate-ordinary-result", rustix::fs::MemfdFlags::CLOEXEC)
            .map(std::fs::File::from)
            .map_err(output_fault)?;
    packet
        .write_all(printed.stdout.as_bytes())
        .map_err(output_fault)?;
    let run_id = fastgate_queue::RunId::new(work.run_id)?;
    reports::Packet::read(
        packet,
        (&run_id, &plan.target),
        0,
        Vec::new(),
        None,
        None,
        None,
    )
    .map(LeafOutcome::Report)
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
    if rows
        .iter()
        .any(|row| row.reported == fastgate_run::Reported::Passed && row.retries != Some(0))
    {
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
