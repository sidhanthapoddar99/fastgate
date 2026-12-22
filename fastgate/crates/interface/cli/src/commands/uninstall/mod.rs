//! `fastgate uninstall`: removes what fastgate keeps for this account, its homes, the machine
//! queue, the scratch and RAM folders runs use, and last the program itself. It lists all of it with
//! sizes first, asks unless told yes, and refuses while a run is active. A project's own files stay.

mod plan;
#[cfg(all(test, unix))]
mod tests;

use crate::frame::confirm::{self, Answer};
use crate::frame::spec::{Ctx, Doc, EnvVar, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::format::bytes;
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_queue::Store;
use fastgate_store::{Area, Source};
use plan::{Kind, Plan, Sources};
use serde::Serialize;
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub(crate) const SPEC: Spec = Spec {
    name: "uninstall",
    group: Group::Rare,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "uninstall",
        examples: &[
            Example {
                run: "fastgate uninstall --dry-run",
                does: "List what would be removed, with sizes, and remove nothing",
            },
            Example {
                run: "fastgate uninstall --dry-run --keep-cache",
                does: "The same list when each home keeps its cached passes",
            },
            Example {
                run: "fastgate uninstall --yes --help",
                does: "Show the help; --yes removes without asking, after the person said yes",
            },
        ],
        failing: &[Example {
            run: "fastgate uninstall",
            does: "Exit 2: there is no terminal to ask on, so nothing is removed without --yes",
        }],
        related: &["home status", "queue"],
        schema: Some(include_str!(
            "../../../../../../schemas/commands/uninstall.json"
        )),
        ..Doc::EMPTY
    }],
    env: &[
        EnvVar {
            name: fastgate_base::env::HOME_ENV,
            meaning: "the home to remove; the default home is removed too when this names another",
            default: Some(fastgate_store::DEFAULT_TEXT),
        },
        EnvVar {
            name: fastgate_base::env::TMPFS_DIR_ENV,
            meaning: "on Linux, the folder in RAM that holds this account's run folders",
            default: Some("/tmp, or /dev/shm where /tmp is on disk"),
        },
    ],
};

/// What a project keeps of its own, which uninstall never touches.
const PROJECTS: &str = "Each project keeps its own fastgate.toml and .fastgate/ folder; delete \
                        them in a project that no longer uses fastgate.\n";

fn command() -> Command {
    Command::new("uninstall")
        .about("Remove fastgate from this account: its home, queue, scratch and the program")
        .long_about(
            "Remove what fastgate keeps for this account: the home that FASTGATE_HOME names or \
             ~/.fastgate, and ~/.fastgate too when FASTGATE_HOME names another; the machine queue; \
             the scratch and RAM folders runs use; and last the running program itself. It lists \
             each with its size first. On a terminal it asks before it removes anything; with no \
             terminal, or with --json, it removes only with --yes. It refuses while a run holds or \
             waits for a share of this machine, or while a service that a resource prepared is \
             still up, because it would delete the only record of it. A project's own fastgate.toml and .fastgate/ folder \
             stay, as do another fastgate on PATH, a test database container and a system file; \
             the list says how to remove each. Windows cannot remove a running program, so there \
             the list names it to delete afterwards.",
        )
        .arg(
            Arg::new("yes")
                .long("yes")
                .action(ArgAction::SetTrue)
                .help("Remove without asking; pass it only after the person said yes"),
        )
        .arg(
            Arg::new("keep-cache")
                .long("keep-cache")
                .action(ArgAction::SetTrue)
                .help("Keep each home's cache folder, whose passes a later install there reuses"),
        )
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .help("List what would be removed, with sizes, and remove nothing"),
        )
}

/// How far the command went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Done {
    /// `--dry-run`: listed only.
    Listed,
    /// The person said no.
    Declined,
    Removed,
    /// Some items could not be removed.
    Incomplete,
}

#[derive(Debug, Serialize)]
struct Report<'a> {
    result: Done,
    #[serde(flatten)]
    queue: Entries,
    #[serde(flatten)]
    plan: &'a Plan,
}

/// What the machine's queue holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Entries {
    /// Runs that hold or wait for a share of this machine. An entry whose state cannot be read
    /// counts, because it may be a run.
    #[serde(rename = "active_runs")]
    pub runs: usize,
    /// Services that a resource of a project keeps for its later runs. No process of fastgate
    /// belongs to one, but the queue holds its only record.
    pub kept_services: usize,
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let sources = sources()?;
    let mut plan = Plan::find(&sources, m.get_flag("keep-cache"))?;
    let held = entries(&sources.homes[0].path)?;
    if m.get_flag("dry-run") {
        return Ok(outcome(&plan, Done::Listed, held, Vec::new()));
    }
    if let Some(why) = refusal(held) {
        return Err(Diagnostic::error(&code::UNINSTALL_RUN_ACTIVE, why).into());
    }
    if !m.get_flag("yes") {
        let preview = format!("{}{PROJECTS}", listing(&plan, false));
        match confirm::ask(ctx.json, &preview, "Remove all of this?") {
            Ok(Answer::Yes) => {}
            Ok(Answer::No) => return Ok(outcome(&plan, Done::Declined, held, Vec::new())),
            Ok(Answer::NotAsked) | Err(_) => return Err(not_confirmed()),
        }
    }
    let faults = remove(&mut plan);
    let done = if faults.is_empty() {
        Done::Removed
    } else {
        Done::Incomplete
    };
    Ok(outcome(&plan, done, held, faults))
}

/// Where this process's environment and build say fastgate keeps its files.
fn sources() -> Result<Sources, Failure> {
    let selected = fastgate_store::locate()?;
    let user_home = std::env::home_dir();
    let mut homes = vec![selected.clone()];
    if selected.source == Source::Variable
        && let Ok(default) =
            fastgate_store::locate_from(None, user_home.clone().map(PathBuf::into_os_string))
        && canonical(&default.path) != canonical(&selected.path)
    {
        homes.push(default);
    }
    let scratch = fastgate_exec::scratch::account_folders()
        .map_err(|e| incomplete(&format!("the scratch folders could not be found: {e}")))?;
    Ok(Sources {
        homes,
        user_home,
        queue: Some(Store::location()?),
        scratch,
        tmpfs: fastgate_queue::launch::tmpfs_folder(),
        program: std::env::current_exe().ok(),
        path: std::env::var_os("PATH"),
        drop_in: fastgate_exec::capabilities::writes::installed_drop_in(),
        containers: fastgate_db::cli::home_containers,
    })
}

fn canonical(path: &Path) -> PathBuf {
    fastgate_base::path::canonical(path).unwrap_or_else(|_| path.to_path_buf())
}

/// What the queue holds now.
pub(crate) fn entries(home: &Path) -> fastgate_diag::Result<Entries> {
    let Some(store) = Store::existing(&Area::Queue.path(home))? else {
        return Ok(Entries::default());
    };
    let scan = store.scan()?;
    Ok(Entries {
        runs: scan.runs(),
        kept_services: scan.kept_services(),
    })
}

/// Why nothing may be removed now, with the command that ends it. A kept service stops it too,
/// because without the queue's record nothing would ever stop that service.
fn refusal(held: Entries) -> Option<String> {
    let Entries {
        runs,
        kept_services: kept,
    } = held;
    if runs > 0 {
        return Some(format!(
            "{runs} queue entries are live or cannot be read, so nothing was removed; wait for \
             the runs `fastgate queue` shows to end"
        ));
    }
    (kept > 0).then(|| {
        format!(
            "{kept} services that projects on this machine prepared for later runs are still up, \
             so nothing was removed; `fastgate resources gc` releases them and names each one that \
             needs the command from another fastgate home, then uninstall again"
        )
    })
}

/// Removes each item in order. After a failure the program stays, so uninstall can run again.
fn remove(plan: &mut Plan) -> Vec<Diagnostic> {
    let mut faults = Vec::new();
    for item in &mut plan.items {
        if item.kind == Kind::Program && !faults.is_empty() {
            continue;
        }
        match fastgate_base::fs::erase::whole(&item.path) {
            Ok(()) => item.removed = true,
            Err(e) => faults.push(Diagnostic::error(
                &code::UNINSTALL_INCOMPLETE,
                format!("{} could not be removed: {e}", item.path.display()),
            )),
        }
    }
    faults
}

fn outcome(plan: &Plan, done: Done, held: Entries, faults: Vec<Diagnostic>) -> Outcome {
    let report = Report {
        result: done,
        queue: held,
        plan,
    };
    Outcome::new()
        .text(text(plan, done, held))
        .field("uninstall", &report)
        .diagnostics(faults)
}

fn text(plan: &Plan, done: Done, held: Entries) -> String {
    let after = matches!(done, Done::Removed | Done::Incomplete);
    let mut out = listing(plan, after);
    if held.runs > 0 {
        let _ = writeln!(
            out,
            "{} runs hold or wait for a share of this machine; uninstall refuses until they end.",
            held.runs
        );
    }
    if held.kept_services > 0 {
        let _ = writeln!(
            out,
            "{} prepared services are still up; uninstall refuses until `fastgate resources gc` \
             releases them.",
            held.kept_services
        );
    }
    out.push_str(match done {
        Done::Listed => "Nothing was removed: --dry-run only lists.\n",
        Done::Declined => "Nothing was removed.\n",
        Done::Removed => "fastgate is uninstalled.\n",
        Done::Incomplete => {
            "Some of it could not be removed, and the program stays so this can run again; the \
             errors name each path.\n"
        }
    });
    out.push_str(PROJECTS);
    out
}

/// Each item with its size, and after a removal whether it went; then what stays and why.
fn listing(plan: &Plan, after: bool) -> String {
    let mut out = String::from("Uninstall removes:\n");
    for item in &plan.items {
        let size = item.bytes.map_or_else(|| "size unknown".to_owned(), bytes);
        let state = match (after, item.removed) {
            (false, _) => "",
            (true, true) => "  removed",
            (true, false) => "  not removed",
        };
        let _ = writeln!(
            out,
            "  {:<11} {size:>12}  {}{state}",
            item.kind.label(),
            item.path.display()
        );
    }
    let (total, uncounted) = plan.total();
    let more = if uncounted { " and some uncounted" } else { "" };
    let _ = writeln!(out, "  {:<11} {:>12}{more}", "total", bytes(total));
    if !plan.left.is_empty() {
        out.push_str("It leaves:\n");
        for left in &plan.left {
            let _ = writeln!(out, "  {}: {}", left.what, left.why);
        }
    }
    out
}

fn not_confirmed() -> Failure {
    Diagnostic::error(
        &code::UNINSTALL_NOT_CONFIRMED,
        "there is no terminal to ask on, so nothing was removed; pass --yes once the person has \
         read the list and said yes",
    )
    .into()
}

fn incomplete(cause: &str) -> Box<Diagnostic> {
    Diagnostic::error(&code::UNINSTALL_INCOMPLETE, cause.to_owned()).boxed()
}
