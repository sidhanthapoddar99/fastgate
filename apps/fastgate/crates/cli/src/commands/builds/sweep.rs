use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use fastgate_diag::{Diagnostic, codes::cli};
#[cfg(target_os = "linux")]
use fastgate_queue::builds::sweep::{self, Options};
#[cfg(target_os = "linux")]
use std::fmt::Write;
use std::path::PathBuf;

pub(super) const DOC: Doc = Doc {
    path: "builds sweep",
    examples: &[
        Example {
            run: "fastgate builds sweep --worktrees --all-incremental --json",
            does: "Estimate all incremental state in the repository's idle worktree profiles",
        },
        Example {
            run: "fastgate builds sweep --owned",
            does: "Estimate obsolete state in retired managed build caches",
        },
        Example {
            run: "fastgate builds sweep --apply --target-dir target",
            does: "Remove obsolete sessions in the specified Cargo target",
        },
    ],
    failing: &[Example {
        run: "fastgate builds sweep --unknown",
        does: "Exit 2: this option does not exist",
    }],
    related: &["doctor"],
    schema: Some(include_str!(
        "../../../../../schemas/commands/builds-sweep.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("sweep")
        .about("Estimate or remove Cargo incremental state under nonblocking profile locks")
        .arg(
            Arg::new("apply")
                .long("apply")
                .action(ArgAction::SetTrue)
                .help("Delete the identified state"),
        )
        .arg(
            Arg::new("all")
                .long("all-incremental")
                .action(ArgAction::SetTrue)
                .help("Include all incremental state in idle profiles"),
        )
        .arg(
            Arg::new("owned")
                .long("owned")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["worktrees", "target"])
                .help("Inspect fastgate's retired managed build caches"),
        )
        .arg(
            Arg::new("worktrees")
                .long("worktrees")
                .action(ArgAction::SetTrue)
                .help("Include this repository's linked worktrees"),
        )
        .arg(
            Arg::new("target")
                .long("target-dir")
                .action(ArgAction::Append)
                .value_parser(value_parser!(PathBuf))
                .conflicts_with("worktrees")
                .help("Inspect a specific Cargo target directory. Repeat for more directories."),
        )
}

#[cfg(target_os = "linux")]
fn checkouts(args: &ArgMatches) -> Result<Vec<PathBuf>, Failure> {
    let cwd = std::env::current_dir()
        .map_err(|error| Diagnostic::error(&cli::BUILDS_SWEEP, error.to_string()))?;
    let repo = fastgate_workspace::git::Repo::open(&cwd)?;
    if args.get_flag("worktrees") {
        Ok(repo.worktrees()?)
    } else {
        Ok(vec![repo.top])
    }
}

#[cfg(target_os = "linux")]
pub(super) fn run(args: &ArgMatches) -> Result<Outcome, Failure> {
    let options = Options {
        apply: args.get_flag("apply"),
        all_incremental: args.get_flag("all"),
    };
    let report = if args.get_flag("owned") {
        let home = fastgate_store::locate()?;
        let store = fastgate_queue::Store::existing(&fastgate_store::Area::Queue.path(&home.path))?;
        sweep::sweep_owned(store.as_ref(), options)
            .map_err(|error| Diagnostic::error(&cli::BUILDS_SWEEP, error.to_string()))?
    } else if let Some(paths) = args.get_many::<PathBuf>("target") {
        sweep::run(&paths.cloned().collect(), options)
    } else {
        sweep::run_checkouts(&checkouts(args)?, options)
    };
    let mut text = if options.apply {
        format!(
            "Removed {} incremental directories, with {} estimated reclaimable.\n",
            report.removed,
            fastgate_queue::bytes(report.reclaimed_bytes)
        )
    } else {
        format!(
            "Dry run: {} incremental directories, with {} estimated reclaimable.\n",
            report.candidates,
            fastgate_queue::bytes(report.reclaimable_bytes)
        )
    };
    for skip in &report.skipped {
        let _ = writeln!(text, "Skipped {} ({})", skip.path.display(), skip.reason);
    }
    Ok(Outcome::new().text(text).field("sweep", &report))
}

#[cfg(not(target_os = "linux"))]
pub(super) fn run(_: &ArgMatches) -> Result<Outcome, Failure> {
    Err(Diagnostic::error(
        &cli::BUILDS_SWEEP,
        "verified Cargo incremental reclamation is unavailable on this platform",
    )
    .into())
}
