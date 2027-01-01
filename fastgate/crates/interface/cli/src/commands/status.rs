//! Worktree history by default, or the machine status document every live view draws.

mod worktree;

use super::load_args::{CONFIG_VARS, load_args, load_options};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::builder::PossibleValue;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::format::bytes;
use fastgate_base::progress::runs_long;
use fastgate_base::written::Written;
use fastgate_status::{Disk, Gatherer, Part, Runs, Setup, Status};
use fastgate_workspace::config::Find;
use std::fmt::Write;
use std::path::{Path, PathBuf};
pub(super) use worktree::age;

pub(crate) const SPEC: Spec = Spec {
    name: "status",
    group: Group::Results,
    project: crate::frame::spec::Project::When(|args| !args.get_flag("machine")),
    command,
    run,
    docs: &[Doc {
        path: "status",
        examples: &[
            Example {
                run: "fastgate status",
                does: "The last recorded result of each check in this worktree",
            },
            Example {
                run: "fastgate status --machine --json --runs 1000 --activity 7",
                does: "The newest 1,000 runs, not 100, and the runs, tests, time and memory of the last 7 days by hour, day, starter and project",
            },
            Example {
                run: "fastgate status --machine --disk --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m",
                does: "Include build folder sizes and read a named config",
            },
        ],
        failing: &[
            Example {
                run: "fastgate status --disk",
                does: "Exit 2: measuring build folders requires --machine",
            },
            Example {
                run: "fastgate status --activity 7",
                does: "Exit 2: the sums of the kept commands come only with --machine --json",
            },
        ],
        related: &["last", "tui", "queue", "times"],
        exit_codes: &[
            (
                0,
                "the document was gathered; a part that could not be read says so inside it",
            ),
            (2, "a usage or config error"),
            (3, "the worktree history could not be read"),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/status.json")),
        env: None,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("status")
        .about("Show this worktree's last results, or the machine's live status")
        .long_about(
            "Show the last recorded result of each check in this worktree, with its start \
             time, filter and paths changed against the recorded Git commit. With --machine, \
             show the machine status document the live view draws: the queue's leases and waiting \
             runs with why each waits, the machine's CPU, memory, pressure and swap, fastgate's \
             own share from its runs' slices, recent results and the times of each check from the store, \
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
            Arg::new("runs")
                .long("runs")
                .value_name("N")
                .value_parser(clap::value_parser!(u64).range(1..=10_000))
                .requires("machine")
                .help(format!("List the newest N runs of every project; the live view lists `retention.listed-runs` [default: {RUNS}]")),
        )
        .arg(
            Arg::new("activity")
                .long("activity")
                .value_name("DAYS")
                .value_parser([
                    PossibleValue::new("1"),
                    PossibleValue::new("7"),
                    PossibleValue::new("30"),
                    // The number that the store kept before a person could set it.
                    PossibleValue::new(ALL).alias("92"),
                ])
                .requires("machine")
                .requires("json")
                .help("Also add up the kept commands of the last DAYS days, or of all that `retention.history-days` keeps, and as many before, by hour, day, starter and project, as the live view's Activity page shows them [default: not read]"),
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

/// The word for every day that is kept.
const ALL: &str = "all";

/// How many runs a one-shot document lists unless `--runs` says, so a script that reads it stays
/// small.
const RUNS: u64 = 100;

/// The runs `--runs` asks for, else [`RUNS`].
fn runs(m: &ArgMatches) -> u64 {
    m.get_one::<u64>("runs").copied().unwrap_or(RUNS)
}

fn machine_status(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (options, warnings) = load_options(m)?;
    let home = fastgate_store::locate()
        .map(|located| located.path)
        .map_err(|d| d.cause);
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
        // One document, read once: the cost of every list is paid once.
        whole: true,
        runs: Runs::Exactly(runs(m)),
    };
    let mut gatherer = Gatherer::new(setup).with_storage(super::projects::storage::read);
    // The sums behind the view's Activity page come only when asked: they can be megabytes on a
    // busy store, and the read adds up every kept command.
    let days = m.get_one::<String>("activity");
    gatherer.want_activity(days.is_some());
    let mut status = gatherer.gather();
    if let (Some(days), Part::Read(activity)) = (days, &mut status.activity) {
        // Every day but the three numbers stands for all of them, which are at least the 30.
        let days = days.parse().unwrap_or(activity.keep_days.max(30));
        keep_days(activity, days);
    }
    Ok(Outcome::new()
        .text(text(&status))
        .diagnostics(warnings)
        .field("status", &status))
}

/// Keeps the buckets of the last `days` days and the same number of days before them, and the
/// habits over `days`, so the document holds what the view's Activity page shows for that range.
fn keep_days(activity: &mut fastgate_status::Activity, days: u32) {
    let inside = |b: &fastgate_status::Bucket| b.age < 2 * days;
    activity.hours.retain(inside);
    activity.days.retain(inside);
    activity.starters.retain(|s| s.days == days);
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
            part(&s.timings, |t| {
                let timed = t.targets.as_ref();
                known(timed.map(|targets| format!("{} checks timed", targets.len())))
            }),
        ),
        ("builds", builds),
        ("wrote", part(&s.commands, |c| wrote(c))),
        ("disk", part(&s.disks, disks)),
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
        for running in &queue.running {
            let targets = running.targets.as_deref().unwrap_or_default();
            if let Some(late) = runs_long(targets, s.at_ms, fastgate_base::format::duration) {
                let _ = writeln!(out, "runs long {} {late}", running.run);
            }
        }
        for waiting in &queue.waiting {
            let context = waiting.queue_context();
            let word = waiting.kind.as_deref();
            let word = word.and_then(fastgate_status::wait::for_what);
            let word = word.map(|word| format!(" {word}:")).unwrap_or_default();
            let _ = write!(out, "waiting   {}{word} {}", waiting.run, waiting.why);
            if !context.is_empty() {
                let _ = write!(out, " · {context}");
            }
            if let Some(expected) = waiting.expected_ms {
                let _ = write!(
                    out,
                    " · expected work {}",
                    fastgate_base::format::duration(expected)
                );
            }
            out.push('\n');
        }
    }
    for c in &s.capabilities {
        let _ = writeln!(out, "{:<10}{}", "can use", capability(c));
    }
    out
}

/// What fastgate's runs wrote today, and what caching kept off the SSD.
fn wrote(c: &fastgate_status::Commands) -> String {
    let mut today = Written::default();
    let days = c.targets.iter().filter(|t| t.age == 0);
    days.for_each(|t| today.add(&t.written()));
    format!("today {}", today.shown(bytes).line())
}

/// What everything wrote to each disk today, and how worn the disk is.
fn disks(d: &fastgate_status::Disks) -> String {
    let one = |disk: &fastgate_status::DiskView| {
        let today = disk.days.iter().find(|day| day.age == 0);
        let floor = if today.is_some_and(|day| day.partial) {
            "at least "
        } else {
            ""
        };
        let today = known(today.map(|day| format!("{floor}{}", bytes(day.bytes))));
        let wear = part(&disk.wear, |wear| format!("{}% used", wear.percent_used));
        format!("{} {today} today by everything, wear {wear}", disk.name)
    };
    d.disks.iter().map(one).collect::<Vec<_>>().join(" · ")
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

#[cfg(test)]
mod tests {
    fn fixture() -> serde_json::Value {
        let text = include_str!("../../../../data/status/tests/fixtures/status.json");
        serde_json::from_str(text).expect("the fixture is JSON")
    }

    #[test]
    fn a_running_run_names_its_test_that_goes_on_far_over_its_usual_time() {
        let mut doc = fixture();
        let now = doc["at_ms"].as_u64().expect("a time");
        let run = &mut doc["queue"]["running"][0];
        let id = run["run"].as_str().expect("an ID").to_owned();
        run["targets"] = serde_json::json!([{"name": "web", "state": "running", "late": [
            {"test": "a::hangs", "started_ms": now - 123_000, "usual_ms": 400, "cap_ms": 900_000},
        ]}]);
        let status: super::Status = serde_json::from_value(doc).expect("a status document");
        let text = super::text(&status);
        let line = format!("\nruns long {id} web: a::hangs has run 2m03s, usually within 400ms\n");
        assert!(text.contains(&line), "{text}");
    }

    #[test]
    fn what_was_written_today_says_where_it_went_and_what_it_lacks() {
        let status: super::Status = serde_json::from_value(fixture()).expect("a status document");
        let text = super::text(&status);
        let line = "\nwrote     today 8.9 GiB+: 8.9 GiB+ to the SSD, 0 B to RAM · \
                    ~2.8 GiB saved by reuse · ~2.8 GiB kept off the SSD, ~24% cached\n";
        assert!(text.contains(line), "{text}");
    }

    #[test]
    fn a_waiting_run_says_its_expected_work_in_the_one_duration_shape() {
        let mut doc = fixture();
        doc["queue"]["waiting"][0]["expected_ms"] = 4_200.into();
        doc["queue"]["waiting"][1]["expected_ms"] = 400.into();
        let status: super::Status = serde_json::from_value(doc).expect("a status document");
        let text = super::text(&status);
        assert!(text.contains(" · expected work 4.2s\n"), "{text}");
        assert!(text.contains(" · expected work 400ms\n"), "{text}");
    }

    #[test]
    fn a_one_shot_document_lists_a_hundred_runs_unless_runs_says() {
        // `--json` is the program's own flag, which every command takes.
        let json = clap::Arg::new("json")
            .long("json")
            .action(clap::ArgAction::SetTrue);
        let parse = |args: &[&str]| {
            super::command()
                .arg(json.clone())
                .try_get_matches_from(args)
        };
        let runs = |args: &[&str]| super::runs(&parse(args).expect("parsed"));
        assert_eq!(runs(&["status", "--machine"]), 100);
        assert_eq!(runs(&["status", "--machine", "--runs", "2500"]), 2_500);
        let refused = |args: &[&str]| parse(args).is_err();
        assert!(refused(&["status", "--machine", "--runs", "0"]));
        assert!(
            refused(&["status", "--runs", "5"]),
            "--runs needs --machine"
        );
    }
}
