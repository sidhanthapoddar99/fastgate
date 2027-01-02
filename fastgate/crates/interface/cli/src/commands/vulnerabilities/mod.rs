//! `fastgate vulnerabilities`: which packages and CI steps of the project have a known
//! vulnerability, from the lists on this machine. Only `refresh` asks the network.

mod check;
mod daily;
mod steps;
mod text;

pub(crate) use check::{Judged, Project};
pub(crate) use daily::{read_lists, start_refresh};

use super::load_args::{CONFIG_VARS, load_args};
use crate::frame::spec::{self, Ctx, Doc, EnvVar, Example, Exit, Failure, Group, Outcome, Spec};
use crate::version::EMBEDDED;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::home as code};
use fastgate_store::Home;
use fastgate_vulnerabilities::{About, Language, Report, Source, Table, Verdict, When};
use serde_json::json;

const ADVISORIES_VAR: EnvVar = EnvVar {
    name: fastgate_base::env::ADVISORIES_ENV,
    meaning: "an address laid out as OSV's, to read the lists of known vulnerabilities from in \
              place of OSV",
    default: Some("OSV's public files"),
};

const VARS: &[EnvVar] = &{
    let [home, config, dir, case_limit, limit] = *CONFIG_VARS.first_chunk().expect("five");
    [home, config, dir, case_limit, limit, ADVISORIES_VAR]
};

const EXIT_CODES: &[(u8, &str)] = &[
    (
        0,
        "every lockfile and CI file was checked, and no finding is as bad as the project's \
         `fail-on`; a loose version such as `@v4` may still be named as not known",
    ),
    (
        1,
        "a finding is as bad as the project's `fail-on`, or worse",
    ),
    (2, "the command line or the config is invalid"),
    (3, "something could not be checked, so nobody knows"),
];

pub(crate) const SPEC: Spec = Spec {
    name: "vulnerabilities",
    group: Group::Checks,
    project: spec::Project::When(|args| args.subcommand().is_none()),
    command,
    run,
    docs: &[
        Doc {
            path: "vulnerabilities",
            examples: &[
                Example {
                    run: "fastgate vulnerabilities --help",
                    does: "Show the help; without --help it checks the project's lockfiles",
                },
                Example {
                    run: "fastgate vulnerabilities --all --config .fastgate/fastgate.yaml --case-limit 1m --limit 30m",
                    does: "Check the project's lockfiles and CI files; --all lists every record, with notices and accepted ones",
                },
            ],
            failing: &[Example {
                run: "fastgate vulnerabilities --config missing/.fastgate/fastgate.yaml",
                does: "Exit 2: the project file is missing",
            }],
            related: &["doctor", "check"],
            exit_codes: EXIT_CODES,
            // Only a refresh asks the source of the lists.
            env: Some(CONFIG_VARS),
            schema: Some(include_str!(
                "../../../../../../schemas/commands/vulnerabilities.json"
            )),
        },
        Doc {
            path: "vulnerabilities refresh",
            examples: &[
                Example {
                    run: "fastgate vulnerabilities refresh --help",
                    does: "Show the help; without --help it reads the lists again now, and waits",
                },
                Example {
                    run: "fastgate vulnerabilities refresh --clear --help",
                    does: "Show the help; --clear removes the lists on this machine and reads nothing",
                },
            ],
            failing: &[Example {
                run: "FASTGATE_ADVISORIES=osv.dev fastgate vulnerabilities refresh",
                does: "Exit 3: the address must start with https:// or http://",
            }],
            related: &["vulnerabilities", "doctor"],
            schema: Some(include_str!(
                "../../../../../../schemas/commands/vulnerabilities-refresh.json"
            )),
            env: Some(&[super::load_args::HOME_VAR, ADVISORIES_VAR]),
            ..Doc::EMPTY
        },
        Doc {
            path: "vulnerabilities show",
            examples: &[
                Example {
                    run: "fastgate vulnerabilities show GHSA-xvch-5gv4-984h --help",
                    does: "Show the help; an ID gives what the lists here say of that advisory",
                },
                Example {
                    run: "fastgate vulnerabilities show CVE-2021-44906 --help",
                    does: "Show the help; any ID of the advisory finds it, such as its CVE number",
                },
            ],
            failing: &[Example {
                run: "fastgate vulnerabilities show GHSA-none",
                does: "Exit 3: no list on this machine names it",
            }],
            related: &["vulnerabilities"],
            schema: Some(include_str!(
                "../../../../../../schemas/commands/vulnerabilities-show.json"
            )),
            env: Some(&[super::load_args::HOME_VAR]),
            ..Doc::EMPTY
        },
    ],
    env: VARS,
};

fn command() -> Command {
    Command::new("vulnerabilities")
        .visible_alias("vulns")
        .about("Check the project's lockfiles and CI steps for known vulnerabilities")
        .long_about(
            "Check the exact versions in the project's lockfiles, for Rust, npm, Bun, pnpm, yarn, \
             Python, Go and .NET, and the steps that its GitHub workflows take from others, \
             against lists of known vulnerabilities on this machine. The lists are a copy of \
             OSV's, which every project here shares, and no name leaves the machine. This command \
             never asks the network; `fastgate vulnerabilities refresh` does.",
        )
        .args_conflicts_with_subcommands(true)
        .arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .help("List every advisory of a package on its own, with notices and accepted ones"),
        )
        .args(load_args())
        .subcommand(
            Command::new("refresh")
                .about("Read the lists of known vulnerabilities again now")
                .long_about(
                    "Read the lists of known vulnerabilities again now, and wait until they are \
                     here. Only the lists of languages that projects on this machine use are read, \
                     whole the first time and then only what changed. A refresh that fails leaves \
                     the old lists as they were.",
                )
                .arg(
                    Arg::new("clear")
                        .long("clear")
                        .action(ArgAction::SetTrue)
                        .help("Remove the lists from this machine, and read nothing"),
                )
                .arg(
                    Arg::new(daily::FLAG)
                        .long(daily::FLAG)
                        .action(ArgAction::SetTrue)
                        .conflicts_with("clear")
                        .hide(true),
                )
                .arg(
                    Arg::new(daily::ASKED)
                        .long(daily::ASKED)
                        .action(ArgAction::SetTrue)
                        .conflicts_with_all(["clear", daily::FLAG])
                        .hide(true),
                ),
        )
        .subcommand(
            Command::new("show")
                .about("Say what the lists here say of one advisory")
                .arg(
                    Arg::new("id")
                        .value_name("ID")
                        .required(true)
                        .help("The advisory, such as GHSA-xvch-5gv4-984h, RUSTSEC-2024-0001 or CVE-2021-44906"),
                ),
        )
}

fn run(ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    match m.subcommand() {
        Some(("refresh", m)) if m.get_flag(daily::FLAG) => daily::refresh(false),
        Some(("refresh", m)) if m.get_flag(daily::ASKED) => daily::refresh(true),
        Some(("refresh", m)) => refresh(m.get_flag("clear")),
        Some(("show", m)) => show(m.get_one::<String>("id").expect("required")),
        _ => check(ctx, m),
    }
}

/// A fault of the lists themselves.
fn fault(why: impl Into<String>) -> Failure {
    Failure(vec![Diagnostic::error(
        &code::VULNERABILITY_LISTS,
        why.into(),
    )])
}

fn check(_ctx: &Ctx<'_>, m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = crate::selection::load(m)?;
    let home = Home::open(&fastgate_store::locate()?)?;
    let report = Project::of(&home, &loaded, None).report(None)?;
    let now = fastgate_base::time::now_ms();
    let mut outcome = Outcome::new()
        .text(text::report(&report, m.get_flag("all"), now))
        .field("vulnerabilities", &report)
        .diagnostics(home.warnings().iter().cloned())
        .diagnostics(loaded.warnings);
    if stale(&report) {
        outcome = outcome.next(fastgate_vulnerabilities::REFRESH);
    }
    // A red finding decides the exit, and what is unknown beside it is still said.
    Ok(match report.verdict {
        Verdict::Passed => outcome,
        Verdict::Red => outcome
            .exit(Exit::Failed)
            .diagnostics(text::red(&report))
            .diagnostics(text::unknown(&report, Diagnostic::warning)),
        Verdict::Unknown => outcome.diagnostics(text::unknown(&report, Diagnostic::error)),
    })
}

/// Whether a list itself is missing or old, which a refresh settles.
fn stale(report: &Report) -> bool {
    (report.unknown.iter()).any(|unknown| unknown.about == About::List)
}

fn refresh(clear: bool) -> Result<Outcome, Failure> {
    let located = fastgate_store::locate()?;
    if clear {
        let home = Home::existing(&located)?;
        let warnings = home
            .as_ref()
            .map_or_else(Vec::new, |home| home.warnings().to_vec());
        let home = home.map(|home| (Table::size(&home), home));
        let bytes = home.as_ref().map_or(0, |(bytes, _)| *bytes);
        if let Some((1.., home)) = &home {
            fastgate_vulnerabilities::clear(home).map_err(fault)?;
        }
        return Ok(Outcome::new()
            .text(format!(
                "Removed the lists of known vulnerabilities, {}.\n",
                fastgate_base::format::bytes(bytes)
            ))
            .diagnostics(warnings)
            .field("cleared_bytes", bytes)
            .field("lists", json!([])));
    }
    let home = Home::open(&located)?;
    let source = Source::of_this_process(EMBEDDED).map_err(fault)?;
    // The project here may use a language no project used before.
    let here = std::env::current_dir().map_or_else(|_| Vec::new(), |here| check::languages(&here));
    let malware = check::machine(&home)?.npm_malware;
    let done = fastgate_vulnerabilities::refresh(&home, &source, &here, malware, When::Now);
    let done = done.map_err(fault)?;
    let table = Table::open(&home).map_err(fault)?;
    let failed = done.iter().any(|one| one.outcome.is_err());
    let lists: Vec<_> = (done.iter())
        .map(|one| {
            json!({
                "language": one.language,
                "records": one.outcome.as_ref().ok(),
                "error": one.outcome.as_ref().err(),
            })
        })
        .collect();
    let now = fastgate_base::time::now_ms();
    let outcome = Outcome::new()
        .diagnostics(home.warnings().iter().cloned())
        .text(text::refreshed(&done, &table, &source.name(), now))
        .field("source", source.name())
        .field("cleared_bytes", None::<u64>)
        .field("lists", lists);
    Ok(match failed {
        true => outcome.diagnostic(Diagnostic::error(
            &code::VULNERABILITY_LISTS,
            "not every list could be read again",
        )),
        false => outcome,
    })
}

fn show(id: &str) -> Result<Outcome, Failure> {
    // A look makes no home and no table.
    let home = Home::existing(&fastgate_store::locate()?)?;
    let home = home.filter(|home| Table::size(home) > 0);
    let home = home.ok_or_else(|| fault("no list was read here yet"))?;
    let table = Table::open(&home).map_err(fault)?;
    let found = table.find(id).map_err(fault)?;
    if found.is_empty() {
        let read: Vec<String> = (table.languages().map_err(fault)?.iter())
            .map(Language::to_string)
            .collect();
        let lists = match read.is_empty() {
            true => "no list was read here yet".to_owned(),
            false => format!("the lists here are for {}", read.join(", ")),
        };
        return Err(fault(format!(
            "no list on this machine names {id}; {lists}"
        )));
    }
    let advisories: Vec<_> = (found.iter())
        .map(|one| {
            json!({
                "id": one.id, "language": one.language, "aliases": one.aliases,
                "title": one.title, "severity": one.severity, "kind": one.kind,
                "url": text::page(&one.id),
            })
        })
        .collect();
    Ok(Outcome::new()
        .diagnostics(home.warnings().iter().cloned())
        .text(text::shown(&found))
        .field("advisories", advisories))
}
