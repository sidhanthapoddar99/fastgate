//! Worktree history by default, or the machine status document every live view draws.

mod worktree;

use super::load_args::{CONFIG_VARS, load_args, load_options};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_status::{Disk, Gatherer, Part, Setup, Status, bytes};
use fastgate_workspace::config::Find;
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub const SPEC: Spec = Spec {
    name: "status",
    group: Group::Results,
    command,
    run,
    docs: &[Doc {
        path: "status",
        examples: &[
            Example {
                run: "fastgate status",
                does: "The last recorded result of each target in this worktree",
            },
            Example {
                run: "fastgate status --machine",
                does: "What runs, what waits, the machine and fastgate's share, read once",
            },
            Example {
                run: "fastgate status --machine --disk --pressure --config fastgate.toml --tier fast --budget 1m",
                does: "Include build folder sizes and memory-pressure samples, and read a named config",
            },
        ],
        failing: &[Example {
            run: "fastgate status --disk",
            does: "Exit 2: measuring build folders requires --machine",
        }],
        related: &["last", "tui", "queue", "times"],
        exit_codes: &[
            (
                0,
                "the document was gathered; a part that could not be read says so inside it",
            ),
            (2, "a usage or config error"),
            (3, "the worktree history could not be read"),
        ],
        schema: Some(include_str!("../../../../schemas/commands/status.json")),
        env: None,
        wrapper: false,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("status")
        .about("Show this worktree's last results, or the machine's live status")
        .long_about(
            "Show each configured target's last recorded result in this worktree, with its start \
             time, filter and paths changed against the recorded Git commit. With --machine, \
             show the machine status document the live view draws: the queue's leases and waiting \
             runs with why each waits, the machine's CPU, memory, pressure and swap, fastgate's \
             own share from its runs' slices, recent results and per-target times from the store, \
             per-project numbers and cached suggestions, the config in force here, and what \
             fastgate can use on this machine. A part that could not be read says unknown and why, \
             never 0 or idle. It \
             reads only: it takes no queue lock and writes nothing.",
        )
        .arg(
            Arg::new("machine")
                .long("machine")
                .action(ArgAction::SetTrue)
                .help("The whole machine's status, every project's runs included"),
        )
        .arg(
            Arg::new("disk")
                .long("disk")
                .requires("machine")
                .action(ArgAction::SetTrue)
                .help("Also measure each worktree's build folders, which can take seconds [default: not measured]"),
        )
        .arg(
            Arg::new("pressure")
                .long("pressure")
                .requires("machine")
                .action(ArgAction::SetTrue)
                .help("Read the recent memory-pressure samples kept by the queue"),
        )
        .args(load_args())
}

fn run(_ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    if m.get_flag("machine") {
        machine_status(m)
    } else {
        worktree::run(m)
    }
}

fn machine_status(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (options, warnings) = load_options(m)?;
    let home = fastgate_store::locate()
        .map(|located| located.path)
        .map_err(|d| d.cause);
    let pressure = m.get_flag("pressure").then(|| pressure(&home));
    let setup = Setup {
        home,
        folder: folder(&options.find),
        config: Some(options),
        version: crate::version::shown().to_owned(),
        disk: if m.get_flag("disk") {
            Disk::Wait
        } else {
            Disk::Skip
        },
        // One document, read once: the case lists' cost is paid once.
        cases: true,
    };
    let mut status = Gatherer::new(setup).gather();
    status.pressure = pressure;
    Ok(Outcome::new()
        .text(text(&status))
        .diagnostics(warnings)
        .field("status", &status))
}

fn pressure(home: &Result<PathBuf, String>) -> Part<fastgate_queue::pressure::Trace> {
    match home
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|home| fastgate_queue::pressure::read(home).map_err(|error| error.to_string()))
    {
        Ok(Some(trace)) => Part::Read(trace),
        Ok(None) => Part::None {
            why: "no recorded pressure samples".into(),
        },
        Err(why) => Part::Unknown { why },
    }
}

/// The folder the config is found from.
fn folder(find: &Find) -> PathBuf {
    match find {
        Find::Upward(dir) => dir.clone(),
        Find::File(file) => file
            .parent()
            .map_or_else(|| file.clone(), Path::to_path_buf),
    }
}

/// A few lines a person reads; `--json` has every number.
fn text(s: &Status) -> String {
    let builds = match &s.analytics {
        Part::Read(a) => part(&a.builds, |b| {
            format!("{} over {} worktrees", bytes(b.bytes), b.worktrees.len())
        }),
        other => part(other, |_| String::new()),
    };
    let rows = [
        ("machine", part(&s.machine, machine)),
        (
            "queue",
            part(&s.queue, |q| {
                format!("{} running, {} waiting", q.running.len(), q.waiting.len())
            }),
        ),
        ("fastgate", part(&s.share, share)),
        (
            "history",
            part(&s.history, |h| format!("{} recent runs", h.runs.len())),
        ),
        (
            "timings",
            part(&s.timings, |t| format!("{} targets timed", t.targets.len())),
        ),
        ("builds", builds),
        (
            "config",
            part(&s.config, |c| {
                format!("{} keys from {}", c.rows.len(), c.file.display())
            }),
        ),
        ("remote", s.remote.state.clone()),
    ];
    let mut out = String::new();
    for (label, body) in rows {
        let _ = writeln!(out, "{label:<10}{body}");
    }
    if let Some(queue) = s.queue.read() {
        for waiting in &queue.waiting {
            let context = waiting.queue_context();
            let _ = write!(out, "waiting   {} {}", waiting.run, waiting.why);
            if !context.is_empty() {
                let _ = write!(out, " · {context}");
            }
            if let Some(expected) = waiting.expected_ms {
                let _ = write!(
                    out,
                    " · expected work {}",
                    super::queue::show::duration(expected)
                );
            }
            out.push('\n');
        }
    }
    if let Some(sweep) = s
        .queue
        .read()
        .and_then(|queue| queue.incremental_sweep.as_ref())
    {
        let summary = part(sweep, |r| {
            format!(
                "{} estimated reclaimed by run {}",
                bytes(r.reclaimed_bytes),
                r.run
            )
        });
        let _ = writeln!(out, "disk sweep  {summary}");
    }
    if let Some(trace) = &s.pressure {
        let summary = part(trace, pressure_summary);
        let _ = writeln!(out, "pressure  {summary}");
    }
    for c in &s.capabilities {
        let _ = writeln!(out, "{:<10}{}", "can use", capability(c));
    }
    out
}

fn pressure_summary(trace: &fastgate_queue::pressure::Trace) -> String {
    let mut summary = format!("{} samples", trace.samples.len());
    let Some(freshness) = &trace.freshness else {
        summary.push_str(", freshness unknown");
        return summary;
    };
    if freshness.stale {
        summary.push_str(", stale");
    }
    if let Some(age) = freshness.newest_sample_age_ms {
        let _ = write!(summary, ", newest {age} ms ago");
    }
    if let Some(error) = &freshness.last_write_error {
        let _ = write!(
            summary,
            ", last write error ({}): {}",
            error.file, error.cause
        );
    }
    summary
}

fn machine(m: &fastgate_status::Machine) -> String {
    let used = m.memory_total.saturating_sub(m.memory_available);
    format!(
        "{} threads, {} busy · memory {} of {} used · load {:.2}",
        m.threads,
        known(m.busy_threads.map(|b| format!("{b:.1}"))),
        bytes(used),
        bytes(m.memory_total),
        m.load1
    )
}

/// fastgate's own use; a total with an unmeasured run says unknown and gives its floor.
fn share(sh: &fastgate_status::Share) -> String {
    let cpu = sh.cpu_threads.map_or_else(
        || format!("unknown (at least {:.1})", sh.cpu_threads_measured),
        |c| format!("{c:.1}"),
    );
    let memory = sh.memory.map_or_else(
        || format!("unknown (at least {})", bytes(sh.memory_measured)),
        bytes,
    );
    format!("{} runs using {cpu} threads and {memory} memory", sh.runs)
}

fn capability(c: &fastgate_status::Capability) -> String {
    use fastgate_status::Switch;
    let state = match c.state {
        Switch::On => "on",
        Switch::Off => "off",
        Switch::Unknown => "unknown",
    };
    match (c.state, &c.enable) {
        (Switch::Off, Some(cmd)) => format!("{}: {state} (turn on: {cmd})", c.title),
        _ => format!("{}: {state}", c.title),
    }
}

fn part<T>(p: &Part<T>, read: impl FnOnce(&T) -> String) -> String {
    match p {
        Part::Read(value) => read(value),
        Part::None { why } => why.clone(),
        Part::Unknown { why } => format!("unknown: {why}"),
    }
}

fn known(v: Option<String>) -> String {
    v.unwrap_or_else(|| "unknown".into())
}
