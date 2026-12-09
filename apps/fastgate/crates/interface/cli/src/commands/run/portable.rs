//! Run serial targets inside one verified portable allocation.

use super::{Started, head_of, run_dir, targets, worst};
use crate::commands::{portable, queue};
use crate::frame::{
    WorkerPlan,
    emit::{self, JobTimings, Printed},
    spec::{Ctx, Failure, Outcome},
};
use crate::runview::{
    Picked,
    output::{self, Shown},
    progress::Progress,
    record,
};
use fastgate_exec::process::guard::Guard;
use fastgate_queue::Lease;
use fastgate_run::machine::{Machine, Need, Share};
use fastgate_schedule::Cap;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use std::time::SystemTime;

pub(super) struct Reserved {
    threads: u32,
    memory: u64,
    environment: Vec<(String, String)>,
}

impl Reserved {
    pub(super) fn new(lease: &Lease) -> Self {
        Self {
            threads: lease.threads(),
            memory: lease.memory(),
            environment: lease.env(),
        }
    }
}

impl Machine for Reserved {
    fn reserve(&self, need: &Need) -> fastgate_diag::Result<Box<dyn Share>> {
        if need.connections != 0 {
            return Err(fastgate_db::unavailable().boxed());
        }
        Ok(Box::new(Self {
            threads: self.threads.min(need.threads).max(1),
            memory: self.memory,
            environment: self.environment.clone(),
        }))
    }
}

impl Share for Reserved {
    fn width(&self) -> u32 {
        self.threads
    }

    fn gate_memory(&self) -> Option<u64> {
        Some(self.memory)
    }

    fn lease_env(&self) -> &[(String, String)] {
        &self.environment
    }

    fn queue(&self) -> &str {
        "machine"
    }

    fn staging_logs(&self) -> std::io::Result<Option<std::path::PathBuf>> {
        Ok(None)
    }
}

pub(super) fn unleased() -> Failure {
    portable::fault("the portable run has no verified lease")
}

pub(super) fn verify(
    home: &Home,
    loaded: &Loaded,
    project: &ProjectId,
    picked: &Picked,
) -> Result<Lease, Failure> {
    let (mut queue, mut warnings) = queue::open_for(home)?;
    let request = portable::request(
        &queue,
        loaded,
        project,
        target(picked),
        Cap::default(),
        &mut warnings,
    )?;
    portable::verify(&mut queue, &request, loaded, Some(&picked.rust_scopes))
}

pub(super) fn launch(
    ctx: &Ctx<'_>,
    home: &Home,
    project: &ProjectId,
    loaded: &Loaded,
    picked: &Picked,
    run_id: &str,
    log: Option<&std::path::Path>,
) -> Result<Outcome, Failure> {
    let (mut queue, mut warnings) = queue::open_for(home)?;
    queue
        .disk_paths
        .extend(super::disks::selection(loaded, &picked.targets)?);
    queue.disk_paths.extend(super::disks::logs(loaded, log));
    let mut request = portable::request(
        &queue,
        loaded,
        project,
        target(picked),
        Cap::default(),
        &mut warnings,
    )?;
    request.run = fastgate_base::RunId::new(run_id)?;
    let opened = crate::commands::queue::project::Checkout::new(&loaded.root);
    let _checkout = crate::commands::run::checkout::hold(&opened)?;
    let plan = WorkerPlan::Run {
        targets: picked.targets.clone(),
        coordinator: None,
    };
    let capture = portable::supervise(
        ctx,
        &queue,
        request,
        loaded,
        plan,
        Some(&picked.rust_scopes),
    )?;
    if capture.exit == 130 {
        return portable::relay(capture, ctx);
    }
    let (mut packet, _) = emit::read_job_packet(capture.stdout).map_err(portable::fault)?;
    if packet.document["exit_code"].as_u64() != Some(u64::from(capture.exit)) {
        return Err(portable::fault("the run exit and report did not agree"));
    }
    if let JobTimings::Pending(rows) = packet.timings {
        record::defer(ctx.live, home, project, &loaded.root, vec![*rows]);
    }
    let stdout = if ctx.json {
        emit::bounded_run_json(&mut packet.document, emit::JOB_REPORT_LIMIT)
            .map_err(portable::fault)?
    } else {
        packet.text
    };
    Ok(Outcome::supervised(Printed {
        run_document: Some(packet.document),
        stdout,
        stderr: packet.diagnostics,
        exit: capture.exit,
        signal: None,
    }))
}

fn target(picked: &Picked) -> &str {
    if let [name] = picked.targets.as_slice() {
        name
    } else {
        "run"
    }
}

pub(in crate::commands) fn gate_tests(
    ctx: &Ctx<'_>,
    args: &clap::ArgMatches,
    loaded: &Loaded,
    picked: &Picked,
    home: &Home,
    project: &ProjectId,
    lease: &Lease,
) -> Result<(Outcome, Option<record::Pending>), Failure> {
    let id = fastgate_base::RunId::generate();
    let run_id = id.as_str();
    let folder = run_dir(home, project, run_id)?;
    let mut diagnostics = Vec::new();
    let scratch = portable::scratch(home, run_id, &mut diagnostics)?;
    let commit = head_of(&crate::commands::queue::project::Checkout::new(
        &loaded.root,
    ));
    let machine = Reserved::new(lease);
    let started = Started {
        loaded,
        home,
        project,
        run_id,
        started: SystemTime::now(),
        run_dir: &folder,
        scratch: &scratch,
        machine: &machine,
        job: None,
        fail_fast: loaded.config.fail_fast,
        commit: commit.as_deref(),
        verdict_args: args.get_flag("cache").then_some(args),
    };
    let rerun = "fastgate gate";
    let mut progress = Progress::new(ctx, run_id, rerun);
    let (report, timing, verdict_notes) = targets(
        &started,
        picked,
        None,
        Guard::Required,
        &mut progress,
        &mut diagnostics,
    )?;
    diagnostics.extend(report.diagnostics.iter().cloned());
    diagnostics.extend(
        report
            .targets
            .iter()
            .flat_map(|target| target.diagnostics.iter().cloned()),
    );
    let output = output::outcome(&Shown {
        verdict_notes: &verdict_notes,
        explain_cache: false,
        runs: &loaded.config.runs,
        picked,
        report: &report,
        run_id,
        run_dir: folder.path(),
        max_output: 30,
        rerun,
    })
    .field("root", &loaded.root)
    .diagnostics(diagnostics)
    .exit(worst(&report));
    Ok((output, timing))
}
