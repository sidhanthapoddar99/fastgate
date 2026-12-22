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
use fastgate_queue::{Ended, Queue};
use fastgate_schedule::{Ask, Class, Request};
use fastgate_store::{Area, Home};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const BUILD_TIMINGS: &str = "template-build.receipt";
/// What a session asks for, for its server and its command.
const MEMORY: u64 = 8 << 30;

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
    let queue = crate::commands::queue::open_for(&home, &loaded.reserve)?;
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
    let mut request = Request {
        run: RunId::generate(),
        project: project_id.to_owned(),
        worktree: project::Checkout::new(&loaded.root).folder(loaded)?,
        target: format!("db:{name}"),
        class: Class::Suite,
        ask: Ask {
            threads_min: width,
            ..Ask::resources(width, MEMORY)
        },
        cap,
        expected_ms: None,
        memory_estimate: None,
        pace: None,
        checkout_cap,
    };
    let most = queue.most_memory(&request)?;
    let memory = MEMORY.min(most);
    request.ask.memory = memory;
    if queue.child_memory_budget().is_none() {
        // Each thread it is granted can add to what it asks for. It starts with no less than that,
        // or than three quarters of the most it may ever get, because other programs always hold
        // some of a small machine.
        queue.size_first(&mut request, memory)?;
        request.ask.memory = memory;
        if let Some(growth) = &mut request.ask.grow {
            growth.min_memory = memory.min(most - most / 4);
        }
    }
    Ok(request)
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
    let executable =
        fastgate_base::own_program::startable().map_err(|e| launch_failed(e.to_string()))?;
    let mut args = vec![executable.into_os_string()];
    args.extend(std::env::args_os().skip(1));
    let run_file = session.opened.run_file.clone();
    let interrupt =
        fastgate_queue::launch::Interrupt::catch().map_err(|e| launch_failed(e.to_string()))?;
    let finished = session
        .lease()
        .run_to_end(
            &args,
            fastgate_queue::launch::StartWait::No,
            (fastgate_queue::launch::Role::Command, &interrupt),
            |cmd| {
                cmd.env(DB_SETUP_FILE_ENV, run_file);
            },
            |_| |_: &Path| {},
        )?
        .ok_or_else(|| launch_failed("the database run was cancelled before it started"))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::amount::Amount;
    use fastgate_queue::{Probe, Store};
    use fastgate_schedule::model::{Limits, Machine};
    use fastgate_workspace::config::{Find, LoadOptions};

    const GIB: u64 = 1 << 30;

    /// What a session of `width` threads is granted on a machine of `total` GiB with `free` bytes
    /// above the floor, in a project whose settings are `config`. It never waits.
    fn granted(config: &str, width: u32, total: u64, free: u64) -> Option<u64> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("fastgate.toml"), config).unwrap();
        let boundaries = dir.path().join(".fastgate/boundaries");
        std::fs::create_dir_all(&boundaries).unwrap();
        std::fs::write(boundaries.join("all.toml"), "paths = ['**']").unwrap();
        let mut options = LoadOptions::files_only(Find::File(dir.path().join("fastgate.toml")));
        options.home = Some(dir.path().join("home"));
        let loaded = fastgate_workspace::config::load(&options).unwrap();
        let floor = 3 * GIB / 2;
        let limits = Limits {
            memory_floor: Amount::Count(floor),
            ..Limits::test_defaults()
        };
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let mut queue = Queue::new(store, limits);
        queue.scopes = false;
        queue.probe = Probe::Fixed(Machine::fixed(32, total * GIB, free + floor));
        queue.cgroups.clear();
        let capacity = Capacity {
            test_threads: width,
            connections_per_case: 1,
        };
        let request = request(&queue, &loaded, "main", "p", Some(capacity)).unwrap();
        let lease = queue.admit(request, fastgate_schedule::Wait::No, &mut |_| {});
        lease.ok().map(|lease| lease.memory())
    }

    /// The session asks for 8 GiB, never starts with less, and more threads bring more.
    #[test]
    fn a_wide_session_gets_memory_for_its_threads() {
        for (width, free, memory) in [
            (2, 118, Some(8 * GIB)),
            (24, 118, Some(48 * GIB)),
            (2, 8, Some(8 * GIB)),
            (2, 7, None),
        ] {
            assert_eq!(
                granted("", width, 123, free * GIB),
                memory,
                "{width} {free}"
            );
        }
    }

    /// Such a machine can never give 8 GiB beside what the system itself takes.
    #[test]
    fn a_session_starts_on_a_small_machine() {
        // Free is what 8, 10 and 12 GiB leave beside the floor and 1 GiB of other programs.
        for (total, free) in [(8, 11 * GIB / 2), (10, 15 * GIB / 2), (12, 15 * GIB / 2)] {
            assert_eq!(granted("", 2, total, free), Some(free), "{total}");
        }
        assert_eq!(granted("", 2, 8, 4 * GIB), None);
    }

    #[test]
    fn a_session_stays_within_its_projects_share() {
        for share in ["4GiB", "4%"] {
            let config = format!("[share]\nmemory = \"{share}\"\n");
            let memory = granted(&config, 2, 123, 100 * GIB).unwrap();
            assert!((4 * GIB..5 * GIB).contains(&memory), "{share}: {memory}");
        }
    }
}
