//! The run behind `fastgate check --reads`: one target, fresh, admitted by the queue as any run is.
//! Its worker runs it under a watch of the whole checkout and leaves what it found in a private
//! folder of the home, which this side reads back once the run ended.

use super::{checkout, machine, reuse, rung::coordinator};
use crate::commands::queue::project::Checkout;
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::{self, Picked, stopped::with_targets};
use clap::ArgMatches;
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::verdict_cache::Audit;
use fastgate_store::Home;
use fastgate_workspace::config::Loaded;
use std::ffi::OsString;
use std::path::Path;
use std::time::SystemTime;

/// The file each worker leaves its audits in, named by its process, so two never share one.
fn file(folder: &Path) -> std::path::PathBuf {
    folder.join(format!("{}.json", std::process::id()))
}

/// Leaves what a worker's audit found in `folder`.
pub(super) fn leave(folder: &Path, audits: &[Audit]) -> Result<(), Failure> {
    let text = serde_json::to_vec(audits).map_err(|why| fault(why.to_string()))?;
    std::fs::write(file(folder), text).map_err(|why| fault(format!("{}: {why}", folder.display())))
}

/// Runs the one target of `picked` as a read audit, with the config options `args` gives. Returns
/// the run's own outcome and what each of its workers found.
pub(in crate::commands) fn run(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    loaded: &Loaded,
    picked: &Picked,
) -> Result<(Outcome, Vec<Audit>), Failure> {
    let opened = Checkout::new(&loaded.root);
    let project = runview::project_id_with(loaded, || Ok(opened.repo()?.common_dir()?))?;
    let home = Home::open(&fastgate_store::locate()?)?;
    let folder = tempfile::Builder::new()
        .prefix(".reads-audit-")
        .tempdir_in(home.root())
        .map_err(|why| fault(format!("{}: {why}", home.root().display())))?;
    let mut queue = crate::commands::queue::open_for(&home, &loaded.reserve)?;
    // The audit always launches a reporting worker. Select run admission here and let
    // the launcher recheck any inherited grant before reserving external memory.
    let _ = queue.enclosing_for_run(false)?;
    let rerun = "fastgate check --reads";
    let _hold = checkout::hold(&opened, || with_targets(rerun.into(), &picked.targets))?;
    let command = words(args, &picked.targets, folder.path());
    let run = RunId::generate();
    let work = machine::Work {
        loaded,
        project: &project,
        picked,
        selection: &picked.targets,
        answered: None,
        filter: None,
        run_id: run.as_str(),
        started: SystemTime::now(),
        commit: None,
        rerun,
        fail_fast: false,
        explain_cache: false,
        worker_command: Some(&command),
        write_cap: None,
        checkout: &opened,
        args: None,
        reuse: None,
        answers_always: false,
        audit: true,
    };
    let outcome = machine::launch(
        &coordinator(ctx),
        &home,
        &queue,
        &work,
        None,
        machine::Turn::First,
    )?
    .continue_value()
    .ok_or_else(machine::unleased)?;
    Ok((outcome, read(folder.path())?))
}

/// The worker's command: the run with every case, as a read audit into `folder`.
fn words(args: &ArgMatches, targets: &[String], folder: &Path) -> Vec<OsString> {
    let mut words: Vec<OsString> = vec!["run".into(), "--json".into(), "--no-fail-fast".into()];
    words.extend([format!("--{}", reuse::AUDIT).into(), folder.into()]);
    words.extend(crate::commands::load_args::given(args));
    words.push("--".into());
    words.extend(targets.iter().map(OsString::from));
    words
}

/// Every audit the run's workers left in `folder`, in a fixed order.
fn read(folder: &Path) -> Result<Vec<Audit>, Failure> {
    let unreadable = |why: &dyn std::fmt::Display| fault(format!("{}: {why}", folder.display()));
    let mut audits = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(|why| unreadable(&why))? {
        let path = entry.map_err(|why| unreadable(&why))?.path();
        let text = std::fs::read(&path).map_err(|why| unreadable(&why))?;
        let found: Vec<Audit> = serde_json::from_slice(&text).map_err(|why| unreadable(&why))?;
        audits.extend(found);
    }
    audits.sort_by(|a, b| a.target.cmp(&b.target));
    Ok(audits)
}

fn fault(why: String) -> Failure {
    Diagnostic::error(&code::CANNOT_START, format!("the read audit failed: {why}")).into()
}
