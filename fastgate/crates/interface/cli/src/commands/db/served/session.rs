//! Linux database session orchestration.

use super::resolve;
use crate::commands::load_args::load_options;
use crate::frame::spec::{Ctx, Failure, Outcome};
use clap::ArgMatches;
use fastgate_base::RunId;
use fastgate_base::env::{DB_CONTROL_SOCKET_ENV, DB_SETUP_FILE_ENV, DB_WORKER_URLS_ENV};
use fastgate_db::control::Control;
use fastgate_db::{Capacity, Database, RunFile, Session, SessionOptions};
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_queue::{Ended, Launch, Queue};
use fastgate_schedule::{Ask, Class, Priority, Request};
use fastgate_store::{Area, Home};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const BUILD_TIMINGS: &str = "template-build.receipt";

pub(crate) fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let name = m.get_one::<String>("database").expect("required");
    let argv: Vec<OsString> = m
        .get_many::<OsString>("command")
        .expect("required")
        .cloned()
        .collect();
    let (options, mut diagnostics) = load_options(m)?;
    let loaded = fastgate_workspace::config::load(&options)
        .map_err(|d| Failure([diagnostics.clone(), d].concat()))?;
    diagnostics.extend(loaded.warnings.iter().cloned());
    let db = resolve::database(&loaded, name)?;
    let home = Home::open(&fastgate_store::locate()?)?;
    let (queue, warnings) = crate::commands::queue::open_for(&home)?;
    diagnostics.extend(warnings);
    if let Some(file) = std::env::var_os(DB_SETUP_FILE_ENV) {
        return scoped_command(Path::new(&file), &db, &queue, &argv, m);
    }
    let options = session_options(m);
    let request = request(&queue, &loaded, name, &db.project_id, options.capacity)?;
    let mut session = Session::reserve(
        &home.path(Area::Db),
        &db,
        &options,
        &queue,
        request,
        super::maintain_borrower,
    )?;
    let status = supervised_child(&mut session);
    let mut opened = session.opened.clone();
    let cases_dir = session.file.cases_dir.clone();
    if let Ok(bytes) = std::fs::read(cases_dir.join(BUILD_TIMINGS)) {
        opened.built_ms = serde_json::from_slice(&bytes).unwrap_or_default();
    }
    // Copies a `db copy` caller left are the session's to clean up, so they are no warning. What
    // could not be cleaned up is an error, with the command's own exit and the summary kept.
    let closed = session.close();
    diagnostics.extend(broker_failures(&cases_dir));
    diagnostics.extend(closed.failures);
    let status = status.map_err(|e| Failure([diagnostics.clone(), e.0].concat()))?;
    let code = fastgate_db::child::shell_code(&status);
    Ok(Outcome::new()
        .text(summary(&opened, code))
        .diagnostics(diagnostics)
        .exit(super::super::passing_on(&status)))
}

fn request(
    queue: &Queue,
    loaded: &fastgate_workspace::config::Loaded,
    name: &str,
    project_id: &str,
    capacity: Option<Capacity>,
) -> Result<Request, Failure> {
    use crate::commands::queue::project;
    let (cap, checkout_cap) = project::caps(queue, loaded, &mut Vec::new())?;
    let width = capacity.map_or(1, |c| c.test_threads);
    Ok(Request {
        run: RunId::generate(),
        project: project_id.to_owned(),
        worktree: project::Checkout::new(&loaded.root).folder(loaded)?,
        target: format!("db:{name}"),
        class: Class::Suite,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: width,
            threads_max: width,
            memory: cap
                .memory
                .filter(|n| *n > 0)
                .unwrap_or(u64::MAX)
                .min(8 << 30),
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap,
        expected_ms: None,
        memory_estimate: None,
        checkout_cap,
    })
}

fn session_options(m: &ArgMatches) -> SessionOptions {
    let capacity = m
        .get_one::<u32>("test-threads")
        .zip(m.get_one::<u32>("connections-per-case"))
        .map(|(&test_threads, &connections_per_case)| Capacity {
            test_threads,
            connections_per_case,
        });
    let createdb_cases = m
        .get_many::<String>("createdb-case")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    SessionOptions {
        capacity,
        createdb_cases,
        handout_timings: m.get_flag("handout-timings"),
        pool_copies: m.get_one::<u32>("pool-copies").copied().unwrap_or(0),
        hook_socket: m
            .get_one::<PathBuf>("hook-socket")
            .cloned()
            .zip(m.get_one::<u32>("hook-pid").copied()),
    }
}

fn summary(opened: &fastgate_db::Opened, code: u8) -> String {
    let built: Vec<String> = opened
        .built_ms
        .iter()
        .map(|b| b.map_or("reused".into(), |ms| format!("built in {ms} ms")))
        .collect();
    format!(
        "database run {} on server {}, template {} ({}); the command exited {code}",
        opened.run,
        opened.identity,
        opened.template,
        built.join(", "),
    )
}

/// One error per case whose wrapper failed. An error replaces the command's exit with 3, because
/// those cases did not run on their own copies and a test runner counted them as failed tests.
fn broker_failures(cases_dir: &std::path::Path) -> Vec<Diagnostic> {
    fastgate_db::wrap::broker_failures(cases_dir)
        .into_iter()
        .map(|(case, cause)| {
            Diagnostic::error(
                &code::CASE_NOT_RUN,
                format!("case {case} did not run on its own copy: {cause}"),
            )
        })
        .collect()
}

fn scoped_command(
    path: &Path,
    db: &Database,
    queue: &Queue,
    argv: &[OsString],
    m: &ArgMatches,
) -> Result<Outcome, Failure> {
    let file = RunFile::read(path)?;
    let prepared = Session::prepare_scoped(&file, db, queue)?;
    let receipt = serde_json::to_vec(&prepared.built_ms).expect("build timings serialize");
    let _ = fastgate_base::fs::atomic::write(&file.cases_dir.join(BUILD_TIMINGS), &receipt)?;
    let urls = m
        .get_flag("prepare-worker-slots")
        .then(|| Session::worker_slots(&file).map(|urls| urls.join(" ")))
        .transpose()?;
    let control = m
        .get_flag("serve-handouts")
        .then(|| Control::start(&file))
        .transpose()?;
    let status = child(
        path,
        &file,
        argv,
        control.as_ref().map(Control::path),
        urls.as_deref(),
    );
    let mut diagnostics: Vec<_> = control
        .and_then(|control| control.close().err())
        .map(|e| *e)
        .into_iter()
        .collect();
    diagnostics.extend(prepared.close_pool().err().map(|e| *e));
    Ok(Outcome::new()
        .diagnostics(diagnostics)
        .exit(super::super::passing_on(&status?)))
}

fn child(
    path: &Path,
    run: &RunFile,
    argv: &[OsString],
    socket: Option<&Path>,
    worker_urls: Option<&str>,
) -> Result<std::process::ExitStatus, Failure> {
    let (program, args) = argv.split_first().expect("required command");
    let mut cmd = std::process::Command::new(program);
    cmd.args(args);
    fastgate_db::bind::clear_inherited(&mut cmd);
    cmd.env_remove(DB_SETUP_FILE_ENV);
    cmd.env(fastgate_base::env::DB_RUN_ENV, &run.run);
    cmd.env(fastgate_base::env::LEASE_ENV, run.queue_run.as_str());
    cmd.env_remove(DB_CONTROL_SOCKET_ENV);
    cmd.env_remove(DB_WORKER_URLS_ENV);
    if let Some(socket) = socket {
        cmd.env(DB_CONTROL_SOCKET_ENV, socket);
    } else {
        cmd.env(fastgate_base::env::DB_RUN_FILE_ENV, path);
    }
    if let Some(urls) = worker_urls {
        cmd.env(DB_WORKER_URLS_ENV, urls);
    }
    fastgate_base::launch::status(&mut cmd)
        .map_err(|e| launch_failed(format!("could not run the database command: {e}")))
}

fn supervised_child(session: &mut Session) -> Result<std::process::ExitStatus, Failure> {
    let executable = std::env::current_exe().map_err(|e| launch_failed(e.to_string()))?;
    let mut args = vec![executable.into_os_string()];
    args.extend(std::env::args_os().skip(1));
    let run_file = session.opened.run_file.clone();
    let interrupt =
        fastgate_queue::launch::Interrupt::catch().map_err(|e| launch_failed(e.to_string()))?;
    let launch = session.lease().launch_observed(
        &args,
        fastgate_queue::launch::StartWait::No,
        &interrupt,
        |cmd| {
            cmd.env(DB_SETUP_FILE_ENV, run_file);
        },
    )?;
    let Launch::Started(started) = launch else {
        return Err(launch_failed(
            "the database run was cancelled before it started",
        ));
    };
    let finished = started.wait_observed(&interrupt, |_| {})?;
    match finished.ended {
        Ended::Exited(status) if finished.left == 0 => Ok(status),
        Ended::Exited(_) => Err(launch_failed(
            "the database command left processes that had to be stopped",
        )),
        Ended::Cancelled(Some(status)) if interrupt.requested() && !status.success() => Ok(status),
        Ended::Cancelled(_) => Err(launch_failed("the database run was cancelled")),
        Ended::NotRun(why) | Ended::Retired(why) => Err(launch_failed(why)),
    }
}

fn launch_failed(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::NO_START, why).into()
}
