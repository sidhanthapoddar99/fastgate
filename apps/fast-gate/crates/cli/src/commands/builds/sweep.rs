use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use fast_gate_diag::{Diagnostic, codes::cli};
use fast_gate_queue::builds::sweep::{self, Options};
use std::{collections::BTreeSet, fmt::Write, path::PathBuf};

pub(super) const DOC: Doc = Doc {
    path: "builds sweep",
    examples: &[
        Example {
            run: "fast-gate builds sweep",
            does: "Estimate obsolete incremental state in this checkout",
        },
        Example {
            run: "fast-gate builds sweep --all-incremental --json",
            does: "Estimate all incremental state in idle profiles",
        },
        Example {
            run: "fast-gate builds sweep --worktrees",
            does: "Estimate obsolete state in the repository's linked worktrees",
        },
        Example {
            run: "fast-gate builds sweep --owned",
            does: "Estimate obsolete state in retired managed build caches",
        },
        Example {
            run: "fast-gate builds sweep --apply --target-dir target",
            does: "Remove obsolete sessions in the specified Cargo target",
        },
    ],
    failing: &[Example {
        run: "fast-gate builds sweep --unknown",
        does: "Exit 2: this option does not exist",
    }],
    related: &["doctor", "builds prune"],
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
                .help("Inspect fast-gate's retired managed build caches"),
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

fn targets(args: &ArgMatches) -> Result<BTreeSet<PathBuf>, Failure> {
    if let Some(paths) = args.get_many::<PathBuf>("target") {
        return Ok(paths.cloned().collect());
    }
    let cwd = std::env::current_dir()
        .map_err(|error| Diagnostic::error(&cli::BUILDS_PRUNE, error.to_string()))?;
    let repo = fast_gate_git::Repo::open(&cwd)?;
    let roots = if args.get_flag("worktrees") {
        repo.worktrees()?
    } else {
        vec![repo.top]
    };
    Ok(roots
        .iter()
        .flat_map(|path| sweep::checkout_targets(path))
        .collect())
}

pub(super) fn run(args: &ArgMatches) -> Result<Outcome, Failure> {
    let options = Options {
        apply: args.get_flag("apply"),
        all_incremental: args.get_flag("all"),
    };
    let report = if args.get_flag("owned") {
        let home = fast_gate_home::locate()?;
        let store =
            fast_gate_queue::Store::existing(&fast_gate_home::Area::Queue.path(&home.path))?;
        sweep::sweep_owned(store.as_ref(), options)
            .map_err(|error| Diagnostic::error(&cli::BUILDS_PRUNE, error.to_string()))?
    } else {
        sweep::run(&targets(args)?, options)
    };
    let mut text = if options.apply {
        format!(
            "Removed {} incremental directories, with {} estimated reclaimable.\n",
            report.removed,
            fast_gate_queue::bytes(report.reclaimed_bytes)
        )
    } else {
        format!(
            "Dry run: {} incremental directories, with {} estimated reclaimable.\n",
            report.candidates,
            fast_gate_queue::bytes(report.reclaimable_bytes)
        )
    };
    for skip in &report.skipped {
        let _ = writeln!(text, "Skipped {} ({})", skip.path.display(), skip.reason);
    }
    Ok(Outcome::new().text(text).field("sweep", &report))
}
