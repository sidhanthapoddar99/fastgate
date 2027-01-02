//! Check the change for leaked keys, including in a checkout without a project file.

mod text;

pub(super) use text::line;

use super::load_args::{CONFIG_VARS, load_args, load_options};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Project, Spec};
use crate::runview::project_id_of;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes};
use fastgate_secrets::{Base, NO_KEY, Report, Verdict, kept};
use fastgate_store::Home;
use fastgate_workspace::config::{self, Find, Secrets};
use fastgate_workspace::git::{Repo, checkout_root};
use serde::Serialize;
use std::path::PathBuf;

pub(crate) const SPEC: Spec = Spec {
    name: "secrets",
    group: Group::Checks,
    project: Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "secrets",
        examples: &[
            Example {
                run: "fastgate secrets --help",
                does: "Show the help. Without --help, check the change with Betterleaks",
            },
            Example {
                run: "fastgate secrets --base main --all --config .fastgate/fastgate.yaml \
                      --case-limit 1m --limit 30m --help",
                does: "Show how to compare with main and include less certain findings",
            },
        ],
        failing: &[Example {
            run: "fastgate secrets --config missing/.fastgate/fastgate.yaml",
            does: "Exit 2: the project file is missing",
        }],
        related: &["check", "vulnerabilities"],
        exit_codes: &[
            (0, "the check finished and no finding fails a whole run"),
            (1, "a leaked key counts under `secrets.level: fail`"),
            (2, "invalid arguments or settings"),
            (3, "the change could not be checked in full"),
        ],
        schema: Some(include_str!(
            "../../../../../../schemas/commands/secrets.json"
        )),
        env: None,
    }],
    env: CONFIG_VARS,
};

fn command() -> Command {
    Command::new("secrets")
        .about("Check a change for leaked keys with Betterleaks")
        .long_about(
            "Use Betterleaks 2 to check added lines, untracked files Git would add, \
             commits and their messages. \
             By default, the check finds keys with a shape of their own, not passwords. \
             fastgate secrets --all lists the less certain ones, among them some passwords. \
             A check by hand runs even without a project file or when the config leaves it out of a run. \
             The key itself is never shown or tested.",
        )
        .args(load_args())
        .arg(
            Arg::new("base")
                .long("base")
                .value_name("REF")
                .help("Compare with the merge base of HEAD and this ref [default: landing branch]"),
        )
        .arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .help("List binary files and less certain findings without changing the verdict"),
        )
}

#[derive(Default)]
struct Settings {
    root: PathBuf,
    project: Option<String>,
    landing: Option<String>,
    rules: Secrets,
    warnings: Vec<Diagnostic>,
}

fn settings(args: &ArgMatches) -> Result<Settings, Failure> {
    let (options, mut warnings) = load_options(args)?;
    match config::load(&options) {
        Ok(loaded) => {
            if let Ok(repo) = Repo::open_kept(&loaded.root) {
                crate::runview::keep_indexes(&loaded, &repo);
            }
            warnings.extend(loaded.warnings);
            Ok(Settings {
                root: loaded.root,
                project: loaded.config.project_id,
                landing: loaded.config.merge.into,
                rules: loaded.config.secrets,
                warnings,
            })
        }
        Err(faults) => {
            if let Find::Upward(here) = &options.find
                && let [missing] = faults.as_slice()
                && missing.code.id == codes::config::NOT_FOUND.id
            {
                return Ok(Settings {
                    root: checkout_root(here).unwrap_or_else(|| here.clone()),
                    warnings,
                    ..Settings::default()
                });
            }
            warnings.extend(faults);
            Err(Failure(warnings))
        }
    }
}

#[derive(Serialize)]
struct Document<'a> {
    #[serde(flatten)]
    report: &'a Report,
    less_sure_count: usize,
    binary_count: usize,
}

fn run(ctx: &Ctx<'_>, args: &ArgMatches) -> Result<Outcome, Failure> {
    let settings = settings(args)?;
    let base = match args.get_one::<String>("base") {
        Some(name) => Base::Named(name),
        None => Base::Landing(settings.landing.as_deref()),
    };
    let mut report = fastgate_secrets::check(&settings.root, &settings.rules, base);
    note(&settings, &report)?;
    let outcome = Outcome::new().diagnostics(settings.warnings);
    let outcome = match report.verdict {
        Verdict::Passed => outcome,
        Verdict::Red => outcome.diagnostic(Diagnostic::error(
            &codes::lint::FINDINGS,
            "the project does not allow leaked keys",
        )),
        Verdict::Unknown => outcome.diagnostic(Diagnostic::error(
            &codes::lint::TOOL_OUTPUT,
            "the check for leaked keys could not finish",
        )),
    };
    let all = args.get_flag("all");
    if !ctx.json {
        return Ok(outcome.text(text::report(&report, all)));
    }
    let less_sure_count = report.less_sure.len();
    let binary_count = report.binary.len();
    if !all {
        report.less_sure.retain(|f| f.what.ends_with(NO_KEY));
        report.binary.clear();
    }
    let document = Document {
        report: &report,
        less_sure_count,
        binary_count,
    };
    Ok(outcome.field("secrets", document))
}

fn note(settings: &Settings, report: &Report) -> Result<(), Failure> {
    let id = project_id_of(settings.project.as_deref(), || {
        Ok(Repo::open_kept(&settings.root)?.common_dir()?)
    });
    if let Ok(id) = id {
        let home = Home::open(&fastgate_store::locate()?)?;
        let now = fastgate_base::time::now_ms();
        kept::note(&home, &settings.root, id.as_str(), report, now);
    }
    Ok(())
}
