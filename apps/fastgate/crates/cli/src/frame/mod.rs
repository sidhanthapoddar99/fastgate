//! The frame every command runs in: it parses the command line, runs the command, prints its
//! outcome as text or one JSON document, maps it to the exit code, and catches panics.

pub(crate) mod admission;
pub mod catalog;
pub(crate) mod confirm;
mod crash;
pub mod emit;
pub(crate) mod events;
pub mod exits;
mod flood;
mod outcome;
mod panic;
mod path;
mod shorthand;
pub(crate) mod skill;
pub mod spec;
pub mod suggest;
pub mod tree;
pub mod usage_error;
pub(crate) mod worker;
mod wrapper;

use clap::ArgMatches;
use clap::error::ErrorKind;
use emit::Printed;
use fastgate_diag::{Diagnostic, codes::cli as code};
pub use worker::{LogDirectory, TargetJob, WorkerPlan};

use events::{Foreground, Mode};
use spec::{Ctx, Failure};
use std::{cell::OnceCell, ffi::OsString, panic::AssertUnwindSafe};

/// Replay this invocation with the plan the queue admitted.
pub fn worker_args(plan: &(impl serde::Serialize + ?Sized)) -> std::io::Result<Vec<OsString>> {
    worker_args_with(plan, None)
}

pub(crate) fn worker_args_with(
    plan: &(impl serde::Serialize + ?Sized),
    live: Option<&events::worker::Address>,
) -> std::io::Result<Vec<OsString>> {
    worker_args_for(plan, live, crate::commands::gate::replay_args())
}

pub(crate) fn worker_args_for(
    plan: &(impl serde::Serialize + ?Sized),
    live: Option<&events::worker::Address>,
    args: impl IntoIterator<Item = OsString>,
) -> std::io::Result<Vec<OsString>> {
    let exe = std::env::current_exe()?;
    let selected = serde_json::to_string(plan)?;
    let channel = live.map(serde_json::to_string).transpose()?;
    Ok(std::iter::once(exe.into_os_string())
        .chain(["__run".into(), selected.into()])
        .chain(
            channel
                .into_iter()
                .flat_map(|channel| ["__live".into(), channel.into()]),
        )
        .chain(args)
        .collect())
}

/// Runs fastgate with this process's arguments and returns its exit code.
pub fn main() -> std::process::ExitCode {
    let mut args: Vec<OsString> = std::env::args_os()
        .take(1)
        .chain(crate::commands::gate::replay_args())
        .collect();
    // The queue's launcher replaces itself with a run's command, so it prints nothing of its own and
    // runs before the parser, which would read the command's own arguments as fastgate's.
    if args.get(1).is_some_and(|a| a == fastgate_queue::LAUNCHER) {
        let code = fastgate_queue::launch::launcher(&args[2..]);
        return std::process::ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    use crate::commands::run::ordinary_cache::ctl;
    if args.get(1).is_some_and(|arg| arg == ctl::NAME) {
        return std::process::ExitCode::from(ctl::run(&args[2..]));
    }
    use crate::commands::run::warm::server;
    if args.get(1).is_some_and(|arg| arg == server::NAME) {
        return std::process::ExitCode::from(server::run(&args[2..]));
    }
    let run_worker = if args.get(1).is_some_and(|arg| arg == "__run") {
        let Some(targets) = args.get(2).and_then(|s| s.to_str()).and_then(|s| {
            if serde_json::from_str::<String>(s).ok().as_deref() == Some(worker::REPORT_PLAN) {
                WorkerPlan::read_report_plan().ok()
            } else {
                serde_json::from_str(s).ok()
            }
        }) else {
            return std::process::ExitCode::from(3);
        };
        args.drain(1..3);
        Some(targets)
    } else {
        None
    };
    let address = run_worker.as_ref().and_then(|_| worker_channel(&mut args));
    let stream = OnceCell::new();
    let cache_activity = std::sync::OnceLock::new();
    panic::set_json(wants_json(&args));
    panic::install();
    let (printed, panics) = panic::guard(AssertUnwindSafe(|| {
        invoke(
            &args,
            run_worker,
            address.as_ref(),
            &stream,
            &cache_activity,
        )
    }));
    let printed = match printed {
        Some(p) if panics.is_empty() => p,
        _ => emit::failed(
            panic::json(),
            if stream.get().is_some() { "run" } else { "" },
            &panics,
            exits::PANIC_EXIT,
        ),
    };
    crash::late();
    let exit = match stream.into_inner() {
        Some(stream) => stream.finish(printed),
        None => {
            let code = emit::write(&printed);
            if let Some(signal) = printed.signal {
                fastgate_db::child::die_by(signal);
            }
            code
        }
    };
    if matches!(exit, 0 | 1)
        && let Some(activity) = cache_activity.into_inner()
        && let Err(error) = activity.finish()
    {
        let warning = Diagnostic::warning(
            &fastgate_diag::codes::home::HOME_IO,
            format!("automatic cache prune could not finish: {error}"),
        );
        eprint!("{}", fastgate_diag::render::text(&warning));
    }
    std::process::ExitCode::from(exit)
}

fn worker_channel(args: &mut Vec<OsString>) -> Option<events::worker::Address> {
    if args.get(1)? != "__live" {
        return None;
    }
    let address = args
        .get(2)?
        .to_str()
        .and_then(|text| serde_json::from_str(text).ok());
    args.drain(1..3);
    address
}

/// `--json` before `--`, read from the raw arguments. Only a command line the parser refuses, and a
/// panic before parsing ends, use it; a parsed command line takes `--json` from the parser.
fn wants_json(args: &[OsString]) -> bool {
    args.iter()
        .skip(1)
        .take_while(|a| *a != "--")
        .any(|a| a == "--json")
}

fn invoke(
    args: &[OsString],
    run_worker: Option<WorkerPlan>,
    address: Option<&events::worker::Address>,
    stream: &OnceCell<Foreground>,
    cache_activity: &std::sync::OnceLock<crate::commands::cache::Activity>,
) -> Printed {
    use crate::commands::queue::output_view;
    if run_worker.is_none() && args.get(1).is_some_and(|arg| arg == output_view::NAME) {
        return emit::result(false, output_view::NAME, output_view::run(&args[2..]));
    }
    if run_worker.is_none() && args.get(1).is_some_and(|arg| arg == output_view::VERIFY) {
        return emit::result(false, output_view::VERIFY, output_view::verify(&args[2..]));
    }
    let root = tree::tree();
    // A root shorthand such as `fastgate --delta-git REF` becomes its command here, before the
    // parser, so a worker that runs this process's arguments again parses the same command.
    let args = shorthand::expand(&root, args);
    let words: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match root.clone().try_get_matches_from(&args) {
        Ok(m) => {
            let json = leaf(&m).get_flag("json");
            if m.get_flag(skill::NAME) {
                panic::set_json(json);
                return emit::result(
                    json,
                    skill::NAME,
                    skill::run(&root, m.subcommand().is_some()),
                );
            }
            let run = m.subcommand_matches("run");
            let json = json || run.is_some_and(|m| m.get_flag("events"));
            panic::set_json(json);
            dispatch(&root, &m, json, run_worker, address, stream, cache_activity)
        }
        Err(e) => {
            let path = path::path_in_args(&root, &words);
            let json = if path::root_flag_in_args(&root, &words, "--skill") {
                panic::json()
            } else {
                parse_mode(&e, &path, &words, stream)
            };
            parse_error(&root, &e, &path, &words, json)
        }
    }
}

/// The run's output mode. A flag is the only switch, never a variable, so an agent can always
/// see why a run looks as it does; with none, a terminal gets the live view and a pipe, where
/// agents read, gets the agent's compact lines.
fn run_mode(run: &ArgMatches, json: bool) -> Mode {
    use std::io::IsTerminal;
    if run.get_flag("events") {
        Mode::Events
    } else if json {
        Mode::Json
    } else if run.get_flag("quiet") {
        Mode::Quiet
    } else if run.get_flag("agent") {
        Mode::Agent
    } else if run.get_flag("headless") {
        Mode::Headless
    } else if run.get_flag("verbose") {
        Mode::Text
    } else if std::io::stdout().is_terminal() {
        Mode::Live
    } else {
        Mode::Agent
    }
}

fn parse_mode(
    error: &clap::Error,
    path: &[String],
    words: &[String],
    stream: &OnceCell<Foreground>,
) -> bool {
    let json = panic::json();
    if path != ["run"]
        || matches!(
            error.kind(),
            ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
        )
    {
        return json;
    }
    let events = !json
        && words
            .iter()
            .take_while(|arg| *arg != "--")
            .any(|arg| arg == "--events");
    let mode = if events {
        Mode::Events
    } else if json {
        Mode::Json
    } else {
        Mode::Quiet
    };
    stream.get_or_init(|| Foreground::start(mode, 30));
    mode.json()
}

fn dispatch(
    root: &clap::Command,
    m: &ArgMatches,
    json: bool,
    run_worker: Option<WorkerPlan>,
    address: Option<&events::worker::Address>,
    stream: &OnceCell<Foreground>,
    cache_activity: &std::sync::OnceLock<crate::commands::cache::Activity>,
) -> Printed {
    let Some((name, sub)) = m.subcommand() else {
        return bare(root, json);
    };
    if name == crash::NAME {
        return emit::result(json, name, Ok(crash::run(sub)));
    }
    if name == flood::NAME {
        return emit::result(json, name, Ok(flood::run(sub)));
    }
    let Some(spec) = crate::commands::ALL.iter().find(|s| s.name == name) else {
        let d = Diagnostic::error(
            &code::INTERNAL,
            format!("the parser knows `{name}` but no module runs it"),
        );
        return emit::failed(json, name, &[d], 3);
    };
    // Configuration can re-exec to remove session variables. That must happen before the
    // foreground registers a signal callback or its writer publishes the first event.
    let run_config = (name == "run").then(|| crate::commands::run::prepare(sub));
    if name == "run" && run_worker.is_none() {
        let max = sub.get_one::<usize>("max-output").copied().unwrap_or(30);
        stream.get_or_init(|| Foreground::start(run_mode(sub, json), max));
    }
    let stream = stream.get();
    let admission = admission::Waits::new(stream.map(|stream| stream.live.clone()));
    let ctx = Ctx {
        cache_activity,
        json,
        live: stream.map(|stream| &stream.live),
        run_config: run_config.as_ref(),
        insight_receipts: None,
        event_address: address,
        landing: std::env::var_os("CTL_MERGE").is_some_and(|value| value == "1"),
        run_worker,
        path: leaf_path(name, sub),
        root,
        admission: &admission,
    };
    let command = ctx.path.join(" ");
    let wrapper = spec
        .docs
        .iter()
        .any(|doc| doc.path == command && doc.wrapper);
    if wrapper && json {
        return emit::failed(json, &command, &[wrapper::refuse_json(&command)], 2);
    }
    let result =
        wrapper::only_a_wrapper_passes_a_child_on(wrapper, &command, (spec.run)(&ctx, sub));
    if ctx
        .run_worker
        .as_ref()
        .is_some_and(|worker| name == "run" || worker.target().is_some())
    {
        emit::job_result(&command, result)
    } else {
        let mut printed = emit::result(json, &command, result);
        ctx.admission.attach(json, &mut printed);
        if wrapper {
            wrapper::to_stderr(printed)
        } else {
            printed
        }
    }
}

/// The matches of the deepest subcommand.
fn leaf(mut m: &ArgMatches) -> &ArgMatches {
    while let Some((_, sub)) = m.subcommand() {
        m = sub;
    }
    m
}

/// The command path the matches reach, such as `["config", "show"]`.
fn leaf_path(name: &str, mut m: &ArgMatches) -> Vec<String> {
    let mut path = vec![name.to_owned()];
    while let Some((sub, sub_m)) = m.subcommand() {
        path.push(sub.to_owned());
        m = sub_m;
    }
    path
}

/// `fastgate` with no command: the short help, and exit 2, because a gate that calls fastgate
/// with an empty command must fail, not pass. A person who typed it at a prompt sees the live view
/// first; it still exits 2 when the view closes, so a script that met that check still fails.
fn bare(root: &clap::Command, json: bool) -> Printed {
    let viewed = crate::commands::tui::invited(json);
    if viewed && let Err(failure) = crate::commands::tui::open(false) {
        return emit::result(false, "tui", Err(failure));
    }
    let names: Vec<&str> = crate::commands::ALL.iter().map(|s| s.name).collect();
    let mut d = Diagnostic::error(&code::MISSING_COMMAND, "`fastgate` needs a command")
        .note(format!("commands: {}", names.join(", ")))
        .next("fastgate --help");
    if viewed {
        d = d.note("the live view closed; `fastgate tui` opens it and exits 0");
    }
    let mut printed = emit::failed(json, "", &[d], 2);
    if !json && !viewed {
        printed.stdout = root.clone().render_help().to_string();
    }
    printed
}

fn parse_error(
    root: &clap::Command,
    e: &clap::Error,
    path: &[String],
    words: &[String],
    json: bool,
) -> Printed {
    match e.kind() {
        ErrorKind::DisplayHelp if json => {
            emit::result(true, "help", crate::commands::help::entry_for(root, path))
        }
        ErrorKind::DisplayVersion => emit::version(json),
        ErrorKind::DisplayHelp => emit::result(
            false,
            "",
            Ok(spec::Outcome::new().text(e.render().to_string())),
        ),
        _ => {
            let d = usage_error::diagnostic(e, path, words);
            emit::result(json, &path.join(" "), Err(Failure::from(d)))
        }
    }
}
