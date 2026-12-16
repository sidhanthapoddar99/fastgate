use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli::CURRENT_DIR};

pub(crate) const SPEC: Spec = Spec {
    name: "drift",
    group: Group::Lint,
    project: crate::frame::spec::Project::Required,
    command,
    run,
    docs: &[Doc {
        path: "drift",
        examples: &[
            Example {
                run: "fastgate drift",
                does: "Inspect tracked changes for test weakening and recent history for churn",
            },
            Example {
                run: "fastgate drift --base main",
                does: "Inspect changes since the merge base with main",
            },
        ],
        failing: &[Example {
            run: "fastgate drift --base no-such-ref",
            does: "Exit 2: the base reference is unknown",
        }],
        related: &["check", "explain"],
        exit_codes: &[
            (0, "no drift findings"),
            (1, "a detector found drift"),
            (2, "invalid input"),
            (3, "Git could not be read"),
        ],
        schema: Some(include_str!("../../../../../schemas/commands/drift.json")),
        env: None,
        wrapper: false,
    }],
    env: &[],
};

fn command() -> Command {
    Command::new("drift")
        .about("Inspect the checkout for agent drift using Git")
        .arg(
            Arg::new("base")
                .long("base")
                .value_name("REF")
                .default_value("HEAD")
                .help("Compare with this ref's merge base"),
        )
}

fn run(_: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    let root =
        std::env::current_dir().map_err(|why| Diagnostic::error(&CURRENT_DIR, why.to_string()))?;
    let base = args.get_one::<String>("base").expect("base has a default");
    let findings = fastgate_slop::drift::inspect(&root, base)?;
    let outcome = if findings.is_empty() {
        Outcome::new().text("No test weakening or Git churn found.\n")
    } else {
        Outcome::new()
    };
    Ok(outcome.diagnostics(findings))
}
