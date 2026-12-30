//! `fastgate tui`: the live view, a full-screen view of the machine status document. Bare
//! `fastgate` opens it too for a person who typed it at a terminal. `fastgate tui theme`: its
//! colour theme, saved in `tui.toml` in fastgate's home.

mod catalogue;
mod here;
mod local;
mod place;
mod projects;
pub(crate) mod settings;

use super::load_args::{
    CASE_LIMIT_VAR, CONFIG_DIR_VAR, CONFIG_VAR, GRAPH_VAR, HOME_VAR, LIMIT_VAR, process_options,
};
use crate::frame::spec::{Ctx, Doc, EnvVar, Example, Failure, Group, Outcome, Spec};
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_status::{Disk, Gatherer, Setup, Status};
use fastgate_tui::Scheme;
use local::Local;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) const SPEC: Spec = Spec {
    name: "tui",
    group: Group::Results,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[
        Doc {
            path: "tui",
            examples: &[
                Example {
                    run: "fastgate tui --help",
                    does: "What the live view shows and its keys",
                },
                Example {
                    run: "fastgate tui theme",
                    does: "The live view's colour theme and the ones on offer",
                },
            ],
            failing: &[
                Example {
                    run: "fastgate tui",
                    does: "Exit 3: stdin and stdout are not a terminal, so the view cannot open",
                },
                Example {
                    run: "fastgate tui --last-page",
                    does: "Exit 3: there is no terminal here either. In one, the view opens on the page it was left on",
                },
            ],
            related: &["status --machine", "queue"],
            env: Some(&[
                HOME_VAR,
                CONFIG_VAR,
                CONFIG_DIR_VAR,
                CASE_LIMIT_VAR,
                LIMIT_VAR,
                GRAPH_VAR,
                NO_TUI_VAR,
            ]),
            ..Doc::EMPTY
        },
        Doc {
            path: "tui theme",
            examples: &[
                Example {
                    run: "fastgate tui theme",
                    does: "Show the saved theme and every theme on offer",
                },
                Example {
                    run: "fastgate tui theme blue",
                    does: "Save blue as the live view's theme",
                },
            ],
            failing: &[Example {
                run: "fastgate tui theme pink",
                does: "Exit 2: no theme has that name",
            }],
            related: &["tui", "config show"],
            schema: Some(include_str!(
                "../../../../../schemas/commands/tui-theme.json"
            )),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
    ],
    env: &[
        HOME_VAR,
        CONFIG_VAR,
        CONFIG_DIR_VAR,
        CASE_LIMIT_VAR,
        LIMIT_VAR,
        GRAPH_VAR,
    ],
};

pub(crate) const NO_TUI_VAR: EnvVar = EnvVar {
    name: fastgate_base::env::NO_TUI_ENV,
    meaning: "set to 1, bare `fastgate` prints its help instead of opening the live view, as an \
              agent whose shell is a terminal needs; `fastgate tui` still opens it",
    default: None,
};

const KEYS: &str = "Pages: 1 Now, 2 Recent, 3 Runs, 4 Errors. Resources: 5 Speed, 6 Disk, 7 Activity, \
Remote CI. Analytics: Analytics, 8 Improve, Vulnerabilities, AI slop guard, Code quality. \
Settings: 9 In force, Global, Project, Project local, Export. Then Integrations. Analytics shows \
what `fastgate analyze` says of many runs, and Improve what to change first. Code quality reads \
one project's Git history over 30 days. Hard places ranks large files that change often. Together \
shows files in different parts that change together. Remote CI and AI slop guard are coming soon. \
Keys: 1 to 9 or Tab in the menu to change page, arrows or j and k to select a row, Enter to open \
it, Esc to go back, / to find, s to sort, t to change the time range, v to change the tab of \
Activity, Analytics or Code quality, w on Analytics to compare with another version, p to choose \
one project of an export, e to read an export from another \
machine there, n to show or hide narrowed runs, \
those given --filter or --case, P to show or hide the projects in temporary folders, on \
Global Space to choose the project of the row, a to choose every temporary one and X to show what \
removing the chosen ones takes and ask, u on Vulnerabilities to read its lists again, c to copy the \
command that the row stands for, r to read everything again, R to restart at once into another \
fastgate installed in this one's place, as the view does by itself once you pause for 10 \
seconds, ? to explain the page, q to quit.";

/// The view starts itself with it for a command that it runs where its person is.
const LEAD: &str = "lead";

const LAST_PAGE: &str = "last-page";
/// As a person writes it.
pub(crate) const LAST_PAGE_FLAG: &str = "--last-page";

/// Where the view opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opens {
    Now,
    /// Where it was left.
    LastPage,
}

fn command() -> Command {
    let names: Vec<&'static str> = Scheme::ALL.iter().map(|s| s.name()).collect();
    Command::new("tui")
        .about("Open the live view: what runs, what failed and why, what is slow, what the disk takes")
        .long_about(format!(
            "Open the live view, a full-screen view of `fastgate status --machine` that reads it \
             again about once a second. The settings pages save the \
             settings you change there, the theme too, in the file each page names. Global also \
             looks for a newer fastgate and installs it when you ask. Every other \
             change is a fastgate command, which the view shows and copies. A value that could not be read \
             shows as unknown, never 0. It needs stdin and stdout to be a terminal; an agent or a \
             script reads `fastgate status --machine --json` instead. Bare `fastgate` opens it \
             too when both are a terminal.\n\n{KEYS}"
        ))
        .arg(
            Arg::new(LAST_PAGE)
                .long(LAST_PAGE)
                .action(ArgAction::SetTrue)
                .help("Open where the view was left [default: open on Now]")
                .long_help(
                    "Open where the live view was left: its page, tab, time range, project and \
                     search, and the run that was open. The view keeps its place in `last-page` in \
                     fastgate's home at each change, so it is there also after its terminal was \
                     closed; of two views, the last change counts. With no place kept, or one that \
                     cannot be read, it opens on Now [default: open on Now]",
                ),
        )
        .arg(
            Arg::new(LEAD)
                .long(LEAD)
                .num_args(1..)
                .allow_hyphen_values(true)
                .value_parser(clap::value_parser!(std::ffi::OsString))
                .hide(true),
        )
        .subcommand(
            Command::new("theme")
                .about("Show or save the live view's colour theme")
                .long_about(
                    "Show the live view's colour theme, or save one in `tui.toml` in fastgate's \
                     home. The view's settings live there, not in `fastgate.yaml`, so fastgate \
                     versions without the view never read them. Saving keeps the file's comments \
                     and every other key. A saved name that is not a theme draws violet.",
                )
                .arg(
                    Arg::new("name")
                        .value_name("NAME")
                        .value_parser(PossibleValuesParser::new(names))
                        .help("The theme to save [default: show the saved one]"),
                ),
        )
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    if let Some(words) = m.get_many::<std::ffi::OsString>(LEAD) {
        return Err(Diagnostic::error(&code::TERMINAL, here::lead(words)).into());
    }
    match m.subcommand() {
        Some(("theme", sub)) => theme(sub.get_one::<String>("name").map(String::as_str)),
        _ => open(
            ctx.json,
            match m.get_flag(LAST_PAGE) {
                true => Opens::LastPage,
                false => Opens::Now,
            },
        ),
    }
}

/// Whether the view can open: a person at a terminal, not a document reader.
pub(crate) fn can_open(json: bool, stdin_is_terminal: bool, stdout_is_terminal: bool) -> bool {
    !json && stdin_is_terminal && stdout_is_terminal
}

/// Whether the terminal says that it can only print, as the shell inside an editor does.
fn only_prints(term: Option<&std::ffi::OsStr>) -> bool {
    term.is_some_and(|term| term == "dumb")
}

/// Whether this process can open the view.
pub(crate) fn here(json: bool) -> bool {
    can_open(
        json,
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    ) && !only_prints(std::env::var_os("TERM").as_deref())
}

/// Whether bare `fastgate` opens the view: a person typed it at a prompt. That needs a terminal
/// on stdin and stdout, no opt-out, and this process leading the terminal's foreground job. An
/// interactive shell gives each command typed at its prompt a process group of its own and hands
/// it the terminal; a command a script runs stays in the script's group, so a script's empty
/// command never opens the view. Where the platform has no foreground job to ask about, the view
/// never opens by itself.
pub(crate) fn invited(json: bool) -> bool {
    here(json)
        && !opted_out(std::env::var_os(fastgate_base::env::NO_TUI_ENV).as_deref())
        && fastgate_base::terminal::leads_foreground() == Some(true)
}

/// Whether `FASTGATE_NO_TUI` turns the view off.
pub(crate) fn opted_out(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

/// Opens the view until the person quits.
pub(crate) fn open(json: bool, opens: Opens) -> Result<Outcome, Failure> {
    Ok(Outcome::new().diagnostics(view(json, opens)?))
}

/// Shows the view until the person quits, and returns the warnings about its settings.
pub(crate) fn view(json: bool, opens: Opens) -> Result<Vec<Diagnostic>, Failure> {
    if !here(json) {
        return Err(Diagnostic::error(
            &code::NO_TERMINAL,
            "the live view needs stdin and stdout to be a terminal that can move its cursor",
        )
        .into());
    }
    let (options, warnings) = process_options()?;
    let located = fastgate_store::locate().map_err(|d| d.cause);
    let home = located
        .as_ref()
        .map(|l| l.path.clone())
        .map_err(Clone::clone);
    let folder = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let (scheme, note) = match home.as_ref().map(|h| settings::saved_theme(h)) {
        Ok(Ok(name)) => (name.as_deref().and_then(Scheme::named), None),
        Ok(Err(why)) => (
            None,
            Some(format!("theme not read, so violet: {}", why.cause)),
        ),
        Err(_) => (None, None),
    };
    let place = match (opens, &home) {
        (Opens::LastPage, Ok(home)) => place::kept(home),
        (Opens::LastPage, Err(_)) | (Opens::Now, _) => None,
    };
    let source = Live(
        Gatherer::new(Setup {
            home: home.clone(),
            folder,
            config: Some(options),
            version: crate::version::shown().to_owned(),
            disk: Disk::Background,
            // No page lists the finished runs, and the view asks for the case lists while Speed shows
            // them.
            whole: false,
            runs: fastgate_status::Runs::Setting,
        })
        .with_storage(super::projects::storage::read),
    );
    let scheme = scheme.unwrap_or(Scheme::Violet);
    let failed =
        |e: std::io::Error| Diagnostic::error(&code::TERMINAL, format!("the live view ended: {e}"));
    let actions = Arc::new(Local::new(located).map_err(failed)?);
    fastgate_tui::run(source, actions, scheme, note, place).map_err(failed)?;
    Ok(warnings)
}

fn theme(name: Option<&str>) -> Result<Outcome, Failure> {
    let located = fastgate_store::locate()?;
    let themes: Vec<&str> = Scheme::ALL.iter().map(|s| s.name()).collect();
    let Some(name) = name else {
        let saved = settings::saved_theme(&located.path)?;
        let draws = saved
            .as_deref()
            .and_then(Scheme::named)
            .unwrap_or(Scheme::Violet);
        let text = match &saved {
            Some(s) if Scheme::named(s).is_some() => format!("theme: {s}\n"),
            Some(s) => format!("theme: {s} is not a theme, so the view draws violet\n"),
            None => "theme: violet, the default; none is saved\n".to_owned(),
        };
        return Ok(Outcome::new()
            .text(format!("{text}themes: {}\n", themes.join(", ")))
            .field("theme", draws.name())
            .field("saved", saved)
            .field("file", None::<String>)
            .field("themes", themes));
    };
    let file = save(&located, name)?;
    Ok(Outcome::new()
        .text(format!("theme {name} saved in {}\n", file.display()))
        .field("theme", name)
        .field("saved", name)
        .field("file", file.display().to_string())
        .field("themes", themes))
}

/// Saves `name` as the theme in the home's `tui.toml`, creating the home on first use.
fn save(located: &fastgate_store::Located, name: &str) -> fastgate_diag::Result<PathBuf> {
    let home = fastgate_store::Home::open(located)?;
    settings::save_theme(&home, name)
}

/// The gatherer, on the view's reader thread.
struct Live(Gatherer);

impl fastgate_tui::Source for Live {
    fn first(&mut self) -> Status {
        self.0.first()
    }
    fn status(&mut self) -> Status {
        self.0.gather()
    }
    fn refresh(&mut self) {
        self.0.refresh_all();
    }
    fn want_cases(&mut self, wanted: bool) {
        self.0.want_cases(wanted);
    }
    fn want_activity(&mut self, wanted: bool) {
        self.0.want_activity(wanted);
    }
    fn want_runs(&mut self, wanted: fastgate_status::RunsWanted) {
        self.0.want_runs(wanted);
    }
    fn want_runs_window(&mut self, ask: Option<fastgate_status::RunsAsk>) {
        self.0.want_runs_window(ask);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_view_opens_only_for_a_person_at_a_terminal() {
        assert!(can_open(false, true, true));
        assert!(!can_open(true, true, true), "--json wants a document");
        assert!(!can_open(false, false, true), "no keys can reach it");
        assert!(
            !can_open(false, true, false),
            "its output goes to a pipe or a file"
        );
    }

    #[test]
    fn a_dumb_terminal_gets_no_view() {
        use std::ffi::OsStr;
        assert!(only_prints(Some(OsStr::new("dumb"))));
        assert!(!only_prints(Some(OsStr::new("xterm-256color"))));
        assert!(!only_prints(None), "Windows sets none");
    }

    #[test]
    fn fastgate_no_tui_turns_the_view_off_unless_empty_or_zero() {
        use std::ffi::OsStr;
        assert!(opted_out(Some(OsStr::new("1"))));
        assert!(opted_out(Some(OsStr::new("yes"))));
        assert!(!opted_out(Some(OsStr::new("0"))));
        assert!(!opted_out(Some(OsStr::new(""))));
        assert!(!opted_out(None));
    }
}
