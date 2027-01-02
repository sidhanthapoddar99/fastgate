//! `fastgate update`: puts a newer release in the place of the program that runs, or says which
//! one there is. The live view's Updates rows and the line after a person's run use the same look.

pub(crate) mod daily;
mod older;
mod view;
pub(crate) use view::{Watch, check_now, install_newest, known};

use crate::frame::events::Live;
use crate::frame::spec::{Ctx, Doc, EnvVar, Example, Failure, Group, Outcome, Spec};
use crate::version::{EMBEDDED, shown};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::version::newer;
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_update::{Checked, Download, Manager, Placed, Release, SELF_INSTALLS, Source};
use serde::Serialize;
use std::io::IsTerminal;
use std::path::Path;

const RELEASES_VAR: EnvVar = EnvVar {
    name: fastgate_base::env::RELEASES_ENV,
    meaning: "a folder or an address laid out as GitHub's releases, to update from in place of \
              GitHub",
    default: Some("fastgate's releases on GitHub"),
};

const HOME_VAR: EnvVar = EnvVar {
    name: fastgate_base::env::HOME_ENV,
    meaning: "the home that keeps the last look for a newer release",
    default: Some(fastgate_store::DEFAULT_TEXT),
};

pub(crate) const SPEC: Spec = Spec {
    name: "update",
    group: Group::Rare,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "update",
        examples: &[
            Example {
                run: "fastgate update --check --help",
                does: "Show the help; --check says whether a newer release is out and changes nothing",
            },
            Example {
                run: "fastgate update 0.3.2 --help",
                does: "Show the help; a version installs that release, an older one too",
            },
        ],
        failing: &[Example {
            run: "fastgate update 0.3",
            does: "Exit 2: a version has three numbers, such as 0.3.2",
        }],
        related: &["setup", "config show"],
        schema: Some(include_str!(
            "../../../../../../schemas/commands/update.json"
        )),
        ..Doc::EMPTY
    }],
    env: &[RELEASES_VAR, HOME_VAR],
};

fn command() -> Command {
    Command::new("update")
        .about("Install the newest fastgate in the place of this one")
        .long_about(
            "Install the newest release of fastgate in the place of this program. It downloads the \
             file for this system, checks it against the release's SHA256SUMS, starts it once and \
             only then puts it in place, so a failed update leaves the installed program as it \
             was. When this version is the newest, or newer, nothing changes. A version installs \
             that release, also an older one. --check only says what there is. It refuses while a \
             run holds or waits for a share of this machine. When fastgate was installed by mise, \
             it refuses to replace the binary and names `mise upgrade`. On a terminal, fastgate \
             also looks once a day beside a person's run and in the live view, and says when a \
             newer release is out; `check-updates: false` in `~/.fastgate/fastgate.yaml` turns \
             that off.",
        )
        .arg(
            Arg::new("release")
                .value_name("VERSION")
                .value_parser(release_version)
                .help("The release to install, such as 0.3.2 [default: the newest one]"),
        )
        .arg(
            Arg::new("check")
                .long("check")
                .action(ArgAction::SetTrue)
                .help("Say which release there is, and change nothing"),
        )
}

/// `0.3.2` or `v0.3.2`, without the `v`.
fn release_version(text: &str) -> Result<String, String> {
    let version = text.strip_prefix('v').unwrap_or(text);
    match fastgate_base::version::parse_semver(version) {
        Some(_) => Ok(version.to_owned()),
        None => Err("a version has three numbers, such as 0.3.2".to_owned()),
    }
}

/// What the command did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Done {
    /// Nothing to install.
    Current,
    /// There is a release to install, and `--check` or this system left the program as it is.
    Available,
    Installed,
}

#[derive(Debug, Serialize)]
struct Report<'a> {
    result: Done,
    /// The version in the program's place: this one's, or that of the fastgate that took its
    /// place since it started.
    have: &'a str,
    /// The newest release with a file for this system; `None` when a version was named.
    newest: Option<&'a str>,
    /// The version put in place.
    installed: Option<&'a str>,
    program: &'a Path,
    /// Another file than this program's own is at its place, the fastgate `have` names.
    replaced: bool,
    /// A newer release that has no file for this system.
    passed_over: Option<&'a str>,
    /// Where to get the release, when fastgate does not replace itself on this system.
    download: Option<&'a Download>,
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let source = source()?;
    let placed = placed()?;
    let check = m.get_flag("check");
    let manager = check_manager(&placed.program, check)?;
    let home = fastgate_store::locate()?.path;
    let named = m.get_one::<String>("release");
    let release = match named {
        Some(version) => source.named(version)?,
        None => look(&source, &home)?,
    };
    let wanted = match named {
        Some(version) => *version != placed.have,
        None => newer(&release.version, &placed.have),
    };
    let download = (wanted && !check && !SELF_INSTALLS)
        .then(|| source.by_hand(&release.version))
        .flatten();
    let done = apply(ctx, &source, &release, &placed, &home, wanted, check)?;
    Ok(outcome(
        &placed,
        &release,
        named.is_none(),
        done,
        download.as_ref(),
        manager,
    ))
}

fn check_manager(program: &Path, check: bool) -> Result<Option<Manager>, Failure> {
    let manager = Manager::of(program);
    if !check && let Some(manager) = manager {
        return Err(Diagnostic::error(&code::UPDATE_NOT_PLACED, manager.refusal(program)).into());
    }
    Ok(manager)
}

fn apply(
    ctx: &Ctx,
    source: &Source,
    release: &Release,
    placed: &Placed,
    home: &Path,
    wanted: bool,
    check: bool,
) -> Result<Done, Failure> {
    match (wanted, check || !SELF_INSTALLS) {
        (false, _) => Ok(Done::Current),
        (true, true) => Ok(Done::Available),
        (true, false) => {
            let progress = !ctx.json && std::io::stderr().is_terminal();
            let ready = || ready(home);
            fastgate_update::install(source, release, &placed.program, progress, &ready)?;
            Ok(Done::Installed)
        }
    }
}

fn outcome(
    placed: &Placed,
    release: &Release,
    is_newest: bool,
    done: Done,
    download: Option<&Download>,
    manager: Option<Manager>,
) -> Outcome {
    let version = release.version.as_str();
    let report = Report {
        result: done,
        have: &placed.have,
        newest: is_newest.then_some(version),
        installed: (done == Done::Installed).then_some(version),
        program: &placed.program,
        replaced: placed.replaced,
        passed_over: release.passed_over.as_deref(),
        download,
    };
    Outcome::new()
        .text(text(&report, version, manager))
        .field("update", &report)
}

fn text(report: &Report<'_>, version: &str, manager: Option<Manager>) -> String {
    let Report { have, program, .. } = report;
    let mut out = match (report.result, report.newest) {
        (Done::Available, newest) if let Some(download) = report.download => {
            let there = if newest.is_some() { "out" } else { "there" };
            format!(
                "fastgate {version} is {there}; you have {have}. fastgate {}, and put its program in \
                 the place of {}.\n",
                by_hand(download),
                program.display()
            )
        }
        (Done::Current, _) if report.replaced => format!(
            "fastgate at {} is already {have}; restart it.\n",
            program.display()
        ),
        (Done::Current, Some(_)) if newer(have, version) => {
            format!(
                "fastgate {have} is newer than the newest release, {version}. Nothing changed.\n"
            )
        }
        (Done::Current, Some(_)) => format!("fastgate {have} is the newest release.\n"),
        (Done::Current, None) => format!("fastgate {have} is installed already.\n"),
        (Done::Available, Some(_)) => format!("{}\n", is_out_for(version, have, manager)),
        (Done::Available, None) => match manager {
            Some(manager) => format!(
                "fastgate {version} can be installed; you have {have}. Installed by {}; run `{}`.\n",
                manager.name(),
                manager.upgrade_command()
            ),
            None => format!(
                "fastgate {version} can be installed; you have {have}. Run `fastgate update {version}`.\n"
            ),
        },
        (Done::Installed, _) => format!(
            "fastgate {version} is installed in {}; it was {have}.\n",
            program.display()
        ),
    };
    if let Some(passed) = report.passed_over {
        out.push_str(&format!(
            "fastgate {passed} is newer and has no file for this system.\n"
        ));
    }
    out
}

/// The one line that says a newer release is out, here and after a run.
fn is_out_for(version: &str, have: &str, manager: Option<Manager>) -> String {
    let cmd = manager.map_or("fastgate update", Manager::upgrade_command);
    format!("fastgate {version} is out; you have {have}. Run `{cmd}`.")
}

/// What a person does on a system whose program fastgate does not replace itself.
fn by_hand(download: &Download) -> String {
    let Download { page, file } = download;
    format!("does not replace itself here: from {page} download {file}")
}

/// What a run asks about versions as it starts: whether a newer release is out, and whether a newer
/// fastgate than this one is installed here.
pub(crate) fn beside(live: &Live, home: &Path) {
    live.daily(daily::start(live.draws(), home));
    live.newer(older::look(home));
}

/// Where the releases are, or why this copy has none to update from.
fn source() -> fastgate_diag::Result<Source> {
    Source::of_this_process(EMBEDDED)
        .ok_or_else(|| Diagnostic::error(&code::UPDATE_NOT_PLACED, DEVELOPMENT.to_owned()).boxed())
}

const DEVELOPMENT: &str = "this is a development build, which no release replaces; install a \
                           release with fastgate's install.sh or install.ps1";

/// The program an update replaces, and its version: this one, or the fastgate that took its place
/// since it started. Both `fastgate update` and the live view's Install ask this.
fn placed() -> fastgate_diag::Result<Placed> {
    let own = fastgate_base::own_program::own().map_err(|e| {
        Diagnostic::error(
            &code::UPDATE_NOT_PLACED,
            format!("the running program could not be found: {e}"),
        )
        .boxed()
    })?;
    fastgate_update::placed(own, shown())
}

/// No run may change its program halfway, so none may be active. A service kept for later runs is
/// none: no process of fastgate belongs to it, and the new version reads its record in the queue.
fn ready(home: &Path) -> Result<(), Box<Diagnostic>> {
    match super::uninstall::entries(home)?.runs {
        0 => Ok(()),
        active => Err(Diagnostic::error(
            &code::UPDATE_RUN_ACTIVE,
            format!(
                "{active} queue entries are live or cannot be read, so fastgate was not changed; \
                 wait for the runs `fastgate queue` shows to end"
            ),
        )
        .boxed()),
    }
}

/// The newest release, kept as the last look.
fn look(source: &Source, home: &Path) -> fastgate_diag::Result<Release> {
    let release = source.newest()?;
    keep(home, Some(release.version.clone()));
    Ok(release)
}

/// Keeps what a look found, in a home that is set up. A record that cannot be written costs only
/// another look, so it stops nothing.
fn keep(home: &Path, newest: Option<String>) {
    let checked = Checked {
        at_ms: fastgate_base::time::now_ms(),
        newest,
    };
    drop(checked.write(home));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(result: Done, newest: Option<&str>, version: &str) -> String {
        let report = Report {
            result,
            have: "0.3.1",
            newest,
            installed: None,
            program: Path::new("/bin/fastgate"),
            replaced: false,
            passed_over: None,
            download: None,
        };
        text(&report, version, None)
    }

    #[test]
    fn a_system_whose_program_stays_gets_the_page_and_the_file() {
        let download = Download {
            page: "https://h/releases/tag/v0.3.2".into(),
            file: "fastgate-x.zip".into(),
        };
        let mut report = Report {
            result: Done::Available,
            have: "0.3.1",
            newest: Some("0.3.2"),
            installed: None,
            program: Path::new("C:/bin/fastgate.exe"),
            replaced: false,
            passed_over: None,
            download: Some(&download),
        };
        let rest = "you have 0.3.1. fastgate does not replace itself here: from \
                    https://h/releases/tag/v0.3.2 download fastgate-x.zip, and put its program in \
                    the place of C:/bin/fastgate.exe.\n";
        assert_eq!(
            text(&report, "0.3.2", None),
            format!("fastgate 0.3.2 is out; {rest}")
        );
        report.newest = None;
        assert_eq!(
            text(&report, "0.3.2", None),
            format!("fastgate 0.3.2 is there; {rest}")
        );
    }

    #[test]
    fn a_replaced_program_whose_place_holds_the_newest_says_restart() {
        for newest in [Some("0.3.2"), None] {
            let report = Report {
                result: Done::Current,
                have: "0.3.2",
                newest,
                installed: None,
                program: Path::new("/bin/fastgate"),
                replaced: true,
                passed_over: None,
                download: None,
            };
            assert_eq!(
                text(&report, "0.3.2", None),
                "fastgate at /bin/fastgate is already 0.3.2; restart it.\n"
            );
        }
    }

    #[test]
    fn a_version_has_three_numbers_and_may_start_with_v() {
        assert_eq!(release_version("v0.3.2").as_deref(), Ok("0.3.2"));
        assert_eq!(release_version("0.3.2").as_deref(), Ok("0.3.2"));
        for wrong in ["0.3", "", "v", "0.3.2-rc1", "newest"] {
            assert!(release_version(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn each_result_says_what_there_is_and_what_changed() {
        assert_eq!(
            said(Done::Current, Some("0.3.1"), "0.3.1"),
            "fastgate 0.3.1 is the newest release.\n"
        );
        assert_eq!(
            said(Done::Current, Some("0.3.0"), "0.3.0"),
            "fastgate 0.3.1 is newer than the newest release, 0.3.0. Nothing changed.\n"
        );
        assert_eq!(
            said(Done::Available, Some("0.3.2"), "0.3.2"),
            "fastgate 0.3.2 is out; you have 0.3.1. Run `fastgate update`.\n"
        );
        assert_eq!(
            said(Done::Installed, None, "0.3.0"),
            "fastgate 0.3.0 is installed in /bin/fastgate; it was 0.3.1.\n"
        );
    }
}
