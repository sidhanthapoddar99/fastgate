//! The frame every command runs in: it parses the command line, runs the command, prints its
//! outcome as text or one JSON document, maps it to the exit code, and catches panics.

pub(crate) mod admission;
pub(crate) mod catalog;
pub(crate) mod confirm;
mod crash;
pub(crate) mod emit;
pub(crate) mod events;
pub(crate) mod exits;
mod flood;
pub(crate) mod folder;
pub(crate) mod handed;
mod moved;
mod outcome;
mod panic;
mod path;
pub(crate) mod project;
pub(crate) mod render;
pub(crate) mod repeated;
mod shorthand;
pub(crate) mod skill;
pub(crate) mod spec;
pub(crate) mod stopped_worker;
pub(crate) mod suggest;
pub(crate) mod tree;
pub(crate) mod usage_error;
pub(crate) mod worker;

use crate::commands::cache::daily::AfterAnswer;
use clap::ArgMatches;
use clap::error::ErrorKind;
use emit::Printed;
use fastgate_base::fs::own_output;
use fastgate_diag::{Diagnostic, codes::cli as code};
use worker::PlanFile;
pub(crate) use worker::{LogDirectory, TargetJob, WorkerPlan};

use events::{Foreground, Mode};
use spec::{Ctx, Failure};
use std::{cell::OnceCell, ffi::OsString, panic::AssertUnwindSafe, sync::OnceLock};

/// The command line that starts a worker, and the file that holds its plan. Keep it until the
/// worker ends, because the file goes with it.
pub(crate) struct WorkerCommand {
    pub(crate) words: Vec<OsString>,
    _plan: PlanFile,
}

/// Replay this invocation with the plan the queue admitted.
pub(crate) fn worker_args(
    lease: &fastgate_queue::Lease,
    plan: &WorkerPlan,
    live: Option<&fastgate_link::events::Endpoint>,
) -> std::io::Result<WorkerCommand> {
    worker_args_for(lease, plan, live, handed::replay_args())
}

pub(crate) fn strip_trace_args(
    args: impl IntoIterator<Item = OsString>,
) -> impl Iterator<Item = OsString> {
    let mut iter = args.into_iter().peekable();
    if iter
        .next_if(|word| word == fastgate_base::trace::ARG_MARKER)
        .is_some()
    {
        let _ = iter.next();
    }
    iter
}

pub(crate) fn worker_args_for(
    lease: &fastgate_queue::Lease,
    plan: &WorkerPlan,
    live: Option<&fastgate_link::events::Endpoint>,
    args: impl IntoIterator<Item = OsString>,
) -> std::io::Result<WorkerCommand> {
    let exe = fastgate_base::own_program::startable()?;
    let handed = PlanFile::write(lease, plan, own_output::files())?;
    let channel = live.map(serde_json::to_string).transpose()?;
    let (role, target) = match plan {
        WorkerPlan::Target { job, .. } => (
            fastgate_base::trace::ProcessRole::Worker,
            Some(job.target.clone()),
        ),
        WorkerPlan::Run { .. } => (fastgate_base::trace::ProcessRole::Coordinator, None),
        _ => (fastgate_base::trace::ProcessRole::Worker, None),
    };
    let trace_seed = fastgate_base::trace::seed_for_child(role, target)
        .map(|seed| serde_json::to_string(&seed))
        .transpose()?;
    let words = std::iter::once(exe.into_os_string())
        .chain(handed::starter_handoff_args())
        .chain(handed::rust_handoff_args())
        .chain(trace_seed.into_iter().flat_map(|seed| {
            [
                OsString::from(fastgate_base::trace::ARG_MARKER),
                seed.into(),
            ]
        }))
        .chain(["__run".into(), handed.path().into()])
        .chain(
            channel
                .into_iter()
                .flat_map(|channel| ["__live".into(), channel.into()]),
        )
        .chain(folder::handed())
        .chain(folder::typed(strip_trace_args(args)))
        .collect();
    Ok(WorkerCommand {
        words,
        _plan: handed,
    })
}

/// Runs fastgate with this process's arguments and returns its exit code.
pub(crate) fn main() -> std::process::ExitCode {
    if let Some((term, colorterm)) = handed::display_term() {
        fastgate_base::env::set_display_term(term, colorterm);
    }
    if let Some(starter) = handed::started_by() {
        starter.take_over();
    }
    let mut args: Vec<OsString> = std::env::args_os()
        .take(1)
        .chain(handed::replay_args())
        .collect();
    if args.len() == 1 && fastgate_queue::builds::alarm::is_program(&args[0]) {
        return match crate::commands::cache::ram::expire(true) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(why) => {
                eprintln!("fastgate: could not release idle RAM cache entries: {why}");
                std::process::ExitCode::from(3)
            }
        };
    }
    // The queue's launcher replaces itself with a run's command, so it prints nothing of its own and
    // runs before the parser, which would read the command's own arguments as fastgate's.
    if args.get(1).is_some_and(|a| a == fastgate_queue::LAUNCHER) {
        let code = fastgate_queue::launch::launcher(&args[2..]);
        return std::process::ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    if args
        .get(1)
        .is_some_and(|arg| arg == fastgate_base::trace::ARG_MARKER)
    {
        if let Some(seed) = args
            .get(2)
            .and_then(|s| s.to_str())
            .and_then(|s| serde_json::from_str(s).ok())
        {
            fastgate_base::trace::init_from_seed(seed);
        } else {
            fastgate_base::trace::init_starter();
        }
        args.drain(1..3.min(args.len()));
    } else {
        fastgate_base::trace::init_starter();
    }
    let cli_parse = fastgate_base::trace::span("cli_parse");
    let run_worker = if args.get(1).is_some_and(|arg| arg == "__run") {
        let handed = args.get(2).map(|path| worker::read_plan(path.as_ref()));
        let (plan, own) = match handed {
            Some(Ok(handed)) => handed,
            why => {
                let why = why.and_then(Result::err).map(|why| format!(": {why}"));
                eprintln!(
                    "fastgate: a worker could not read its plan{}",
                    why.unwrap_or_default()
                );
                return std::process::ExitCode::from(3);
            }
        };
        args.drain(1..3);
        own_output::keep(own);
        Some(plan)
    } else {
        own_output::keep(own_output::of_this_process());
        fastgate_queue::store::note_start();
        fastgate_update::sweep_aside();
        None
    };
    let address = run_worker.as_ref().and_then(|_| worker_channel(&mut args));
    folder::take(&mut args);
    // A run's worker stopped by a signal still writes its report, saying it was interrupted.
    let is_worker = run_worker.is_some();
    if let Some(plan) = &run_worker {
        stopped_worker::report_on_stop(plan);
    }
    let (stream, after_answer) = (OnceCell::new(), OnceLock::new());
    let asks = !is_worker && is_run(&args);
    panic::set_json(wants_json(&args));
    panic::install();
    let (printed, panics) = panic::guard(AssertUnwindSafe(|| {
        invoke(
            &args,
            run_worker,
            address.as_ref(),
            (&stream, &after_answer),
            Some(cli_parse),
        )
    }));
    let printed = printed.filter(|_| panics.is_empty());
    let printed = printed.unwrap_or_else(|| crash::told(&panics, stream.get().is_some(), asks));
    crash::late();
    let exit = match stream.into_inner() {
        Some(stream) => stream.finish(printed),
        None => answer(printed, is_worker),
    };
    if let Some(cleanup) = after_answer.into_inner()
        && exit != events::INTERRUPTED
    {
        // The answer is out, so not even a crash in here may change the exit.
        let clean = AssertUnwindSafe(|| cleanup.clean(panic::json()));
        let _ = panic::guard(clean);
    }
    std::process::ExitCode::from(exit)
}

/// Prints what a command without a foreground says, then keeps what it leaves in the store, and
/// returns the exit code.
fn answer(mut printed: Printed, is_worker: bool) -> u8 {
    let leaves = printed.leaves.take();
    let exit = if is_worker {
        stopped_worker::write(&printed)
    } else {
        emit::write(&printed)
    };
    if let Some(leaves) = leaves {
        leaves.settle(exit);
    }
    exit
}

fn worker_channel(args: &mut Vec<OsString>) -> Option<fastgate_link::events::Endpoint> {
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

/// Whether the first word that is no flag is `run`, read from the raw arguments, because a crash can
/// come before the parser knows it.
fn is_run(args: &[OsString]) -> bool {
    let words = args.iter().skip(1);
    let mut words = words.skip_while(|arg| arg.to_string_lossy().starts_with('-'));
    words.next().is_some_and(|word| word == "run")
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
    address: Option<&fastgate_link::events::Endpoint>,
    (stream, after_answer): (&OnceCell<Foreground>, &OnceLock<AfterAnswer>),
    mut cli_parse: Option<fastgate_base::trace::SpanGuard>,
) -> Printed {
    let root = tree::tree();
    let given = args;
    // Expand the worktree shorthand before parsing, so a worker can replay the same arguments.
    let args = shorthand::expand(&root, given);
    let words: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if let Some((name, moved)) = moved::told(&root, &words) {
        return emit::result(panic::json(), name, Err(Failure::from(moved)));
    }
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
            drop(cli_parse.take());
            if let Err(failure) = folder::enter(&root, given, &m) {
                if let Some(run) = run {
                    stream.get_or_init(|| start(run, json));
                }
                let path = m.subcommand().map(|(name, sub)| leaf_path(name, sub));
                let command = path.unwrap_or_default().join(" ");
                return emit::result(json, &command, Err(failure));
            }
            if run_worker.is_none()
                && m.subcommand_matches("cache")
                    .and_then(ArgMatches::subcommand_name)
                    != Some("clear-ram")
            {
                // Manual cleanup includes overdue builds in its own byte count.
                let _ = crate::commands::cache::ram::expire(false);
            }
            let cells = (stream, after_answer);
            dispatch(&root, &m, json, run_worker, address, cells)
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
/// see why a run looks as it does; with none, the output says it.
fn run_mode(run: &ArgMatches, json: bool) -> Mode {
    if run.get_flag("events") {
        Mode::Events
    } else if json {
        Mode::Json
    } else if run.get_flag("agent") {
        Mode::Agent
    } else if run.get_flag("headless") {
        Mode::Headless
    } else {
        Mode::of_output(false)
    }
}

/// The run's foreground in the mode its flags ask for.
fn start(run: &ArgMatches, json: bool) -> Foreground {
    let max = run.get_one::<usize>("max-output").copied();
    Foreground::start(run_mode(run, json), max.unwrap_or(events::MAX_OUTPUT))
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
        Mode::Usage
    };
    stream.get_or_init(|| Foreground::start(mode, 30));
    mode.json()
}

fn dispatch(
    root: &clap::Command,
    m: &ArgMatches,
    json: bool,
    run_worker: Option<WorkerPlan>,
    address: Option<&fastgate_link::events::Endpoint>,
    (stream, after_answer): (&OnceCell<Foreground>, &OnceLock<AfterAnswer>),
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
    // Workers replay an admitted command and publish a private report format.
    if run_worker.is_none()
        && let Err(failure) = project::require(spec, sub)
    {
        if name == "run" && sub.get_flag("events") {
            stream.get_or_init(|| start(sub, json));
        }
        return emit::result(json, &leaf_path(name, sub).join(" "), Err(failure));
    }
    // Configuration can re-exec to remove session variables. That must happen before the
    // foreground registers a signal callback or its writer publishes the first event.
    if run_worker.is_some() && name == "run" {
        // Shared Git answers are needed during configuration loading. The report of a worker of
        // several kinds goes on after them, with no seal before.
        let start = match &run_worker {
            Some(WorkerPlan::Gate { .. }) => 0,
            _ => fastgate_link::report::SEAL,
        };
        worker::receive_known(start);
    }
    let run_config =
        (name == "run").then(|| crate::commands::run::prepare(sub, run_worker.is_none()));
    if name == "run" && run_worker.is_none() {
        let _setup = fastgate_base::trace::span("run_setup");
        stream.get_or_init(|| start(sub, json));
    }
    let stream = stream.get();
    let admission = admission::Waits::new(stream.map(|stream| stream.live.clone()));
    let ctx = Ctx {
        json,
        live: stream.map(|stream| &stream.live),
        run_config: run_config.as_ref(),
        gate_times: None,
        event_address: address,
        after_answer: run_worker.is_none().then_some(after_answer),
        run_worker,
        path: leaf_path(name, sub),
        root,
        admission: &admission,
    };
    let command = ctx.path.join(" ");
    crash::for_test(&ctx);
    let result = (spec.run)(&ctx, sub);
    if matches!(
        ctx.run_worker,
        Some(WorkerPlan::Run { .. } | WorkerPlan::Target { .. })
    ) {
        emit::job_result_with_trace(&command, result)
    } else {
        let mut printed = emit::result(json, &command, result);
        ctx.admission.attach(json, &mut printed);
        printed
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
    if viewed
        && let Err(failure) = crate::commands::tui::open(false, crate::commands::tui::Opens::Now)
    {
        return emit::result(false, "tui", Err(failure));
    }
    let shown = root.get_subcommands().filter(|sub| !sub.is_hide_set());
    let names: Vec<&str> = shown.map(clap::Command::get_name).collect();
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
        ErrorKind::DisplayHelp => {
            let text = e.render().to_string();
            let long = path.is_empty() && text.trim_end().ends_with(tree::AGENT_LINE);
            let text = if long { with_nudge(text) } else { text };
            emit::result(false, "", Ok(spec::Outcome::new().text(text)))
        }
        _ => {
            let d = usage_error::diagnostic(e, path, words);
            emit::result(json, &path.join(" "), Err(Failure::from(d)))
        }
    }
}

/// The long root help ends with the skill's nudge when an agent asks for it. `-h` stays within one
/// screen, so it has none.
fn with_nudge(text: String) -> String {
    use crate::commands::help::nudge;
    nudge::append(text, nudge::for_this_process().as_ref())
}

#[cfg(test)]
mod tests;
