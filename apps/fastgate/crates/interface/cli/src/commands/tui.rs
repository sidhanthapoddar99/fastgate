//! `fastgate tui`: the live view, a full-screen view of the machine status document. Bare
//! `fastgate` opens it too for a person who typed it at a terminal. `fastgate tui theme`: its
//! colour theme, saved in `tui.toml` in fastgate's home.

use super::load_args::{
    BUDGET_VAR, CONFIG_DIR_VAR, CONFIG_VAR, HOME_VAR, TIER_VAR, process_options,
};
use crate::frame::spec::{Ctx, Doc, EnvVar, Example, Failure, Group, Outcome, Spec};
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_status::{Disk, Gatherer, Setup, Status};
use fastgate_tui::Scheme;
use std::io::{IsTerminal, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const SPEC: Spec = Spec {
    name: "tui",
    group: Group::Results,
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
            failing: &[Example {
                run: "fastgate tui",
                does: "Exit 3: stdin and stdout are not a terminal, so the view cannot open",
            }],
            related: &["status --machine", "queue"],
            env: Some(&[
                HOME_VAR,
                CONFIG_VAR,
                CONFIG_DIR_VAR,
                TIER_VAR,
                BUDGET_VAR,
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
    env: &[HOME_VAR, CONFIG_VAR, CONFIG_DIR_VAR, TIER_VAR, BUDGET_VAR],
};

/// Set to anything but empty or `0`, bare `fastgate` prints its help and never opens the view.
pub const NO_TUI_ENV: &str = "FASTGATE_NO_TUI";

pub const NO_TUI_VAR: EnvVar = EnvVar {
    name: NO_TUI_ENV,
    meaning: "set to 1, bare `fastgate` prints its help instead of opening the live view, as an \
              agent whose shell is a terminal needs; `fastgate tui` still opens it",
    default: None,
};

const KEYS: &str = "Pages: 1 Now, 2 Live queue, 3 Machine, 4 History, 5 Timings, 6 Analytics, \
7 Config, 8 Remote hosts, 9 Settings. Keys: 1-9 or Tab to change page, arrows or j and k to move, \
Enter to open a run in History or use a theme in Settings, / to search History, p to show one \
project, r to read everything again, ? for help, q to quit.";

fn command() -> Command {
    let names: Vec<&'static str> = Scheme::ALL.iter().map(|s| s.name()).collect();
    Command::new("tui")
        .about("Open the live view of the machine: runs, waits, use, results and times")
        .long_about(format!(
            "Open the live view, a full-screen view of `fastgate status --machine` that reads it \
             again about once a second. It only reads: each change is a fastgate command, and \
             Settings names the command for each capability. A value that could not be read \
             shows as unknown, never 0. It needs stdin and stdout to be a terminal; an agent or a \
             script reads `fastgate status --machine --json` instead. Bare `fastgate` opens it \
             too when both are a terminal.\n\n{KEYS}"
        ))
        .subcommand(
            Command::new("theme")
                .about("Show or save the live view's colour theme")
                .long_about(
                    "Show the live view's colour theme, or save one in `tui.toml` in fastgate's \
                     home. The view's settings live there, not in fastgate.toml, so fastgate \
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
    match m.subcommand() {
        Some(("theme", sub)) => theme(sub.get_one::<String>("name").map(String::as_str)),
        _ => open(ctx.json),
    }
}

/// Whether the view can open: a person at a terminal, not a document reader.
pub fn can_open(json: bool, stdin_is_terminal: bool, stdout_is_terminal: bool) -> bool {
    !json && stdin_is_terminal && stdout_is_terminal
}

/// Whether this process can open the view.
pub fn here(json: bool) -> bool {
    can_open(
        json,
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    )
}

/// Whether bare `fastgate` opens the view: a person typed it at a prompt. That needs a terminal
/// on stdin and stdout, no opt-out, and this process leading the terminal's foreground job. An
/// interactive shell gives each command typed at its prompt a process group of its own and hands
/// it the terminal; a command a script runs stays in the script's group, so a script's empty
/// command never opens the view.
#[cfg(unix)]
pub fn invited(json: bool) -> bool {
    here(json)
        && !opted_out(std::env::var_os(NO_TUI_ENV).as_deref())
        && leads(
            rustix::process::getpid().as_raw_nonzero().get(),
            rustix::process::getpgrp().as_raw_nonzero().get(),
            rustix::termios::tcgetpgrp(std::io::stdin())
                .ok()
                .map(|group| group.as_raw_nonzero().get()),
        )
}

#[cfg(windows)]
pub fn invited(_json: bool) -> bool {
    false
}

/// Whether `FASTGATE_NO_TUI` turns the view off.
#[cfg(unix)]
pub fn opted_out(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

/// Whether process `pid`, in group `group`, leads the terminal's foreground group `foreground`.
#[cfg(unix)]
pub fn leads(pid: i32, group: i32, foreground: Option<i32>) -> bool {
    pid == group && foreground == Some(group)
}

/// Opens the view until the person quits.
pub fn open(json: bool) -> Result<Outcome, Failure> {
    if !here(json) {
        return Err(Diagnostic::error(
            &code::NO_TERMINAL,
            "the live view needs stdin and stdout to be a terminal",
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
    let (scheme, note) = match home.as_ref().map(|h| saved(h)) {
        Ok(Ok(name)) => (name.as_deref().and_then(Scheme::named), None),
        Ok(Err(why)) => (
            None,
            Some(format!("theme not read, so violet: {}", why.cause)),
        ),
        Err(_) => (None, None),
    };
    let source = Live(Gatherer::new(Setup {
        home: home.clone(),
        folder,
        config: Some(options),
        version: crate::version::shown().to_owned(),
        disk: Disk::Background,
        // Read while the Timings page shows them; the view asks.
        cases: false,
    }));
    let scheme = scheme.unwrap_or(Scheme::Violet);
    fastgate_tui::run(source, &Local { located }, scheme, note).map_err(|e| {
        Diagnostic::error(
            &code::TERMINAL,
            format!("the live view could not use the terminal: {e}"),
        )
    })?;
    Ok(Outcome::new().diagnostics(warnings))
}

/// The theme name saved in the home's `tui.toml`, if any.
fn saved(home: &Path) -> fastgate_diag::Result<Option<String>> {
    fastgate_store::tui_file::saved_theme(home)
}

fn theme(name: Option<&str>) -> Result<Outcome, Failure> {
    let located = fastgate_store::locate()?;
    let themes: Vec<&str> = Scheme::ALL.iter().map(|s| s.name()).collect();
    let Some(name) = name else {
        let saved = saved(&located.path)?;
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
    fastgate_store::tui_file::save_theme(&home, name)
}

/// The gatherer, on the view's reader thread.
struct Live(Gatherer);

impl fastgate_tui::Source for Live {
    fn status(&mut self) -> Status {
        self.0.gather()
    }
    fn refresh(&mut self) {
        self.0.refresh_all();
    }
    fn want_cases(&mut self, wanted: bool) {
        self.0.want_cases(wanted);
    }
}

/// What the view may ask: a log's end, and the same theme save `tui theme` does.
struct Local {
    located: Result<fastgate_store::Located, String>,
}

impl fastgate_tui::Actions for Local {
    /// Reads on a thread of its own and waits at most [`LOG_WAIT`], so a log on a stalled disk
    /// cannot freeze the view; a read that never ends leaves only that thread behind.
    fn log(&self, path: &Path, max: usize) -> Result<String, String> {
        let owned = path.to_owned();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("fastgate-log".into())
            .spawn(move || drop(send.send(tail(&owned, max))))
            .map_err(|e| format!("the log could not be read: {e}"))?;
        match receive.recv_timeout(LOG_WAIT) {
            Ok(read) => read.map_err(|e| format!("{} could not be read: {e}", path.display())),
            Err(_) => Err(format!(
                "{} gave nothing within {} s; its disk may be stalled",
                path.display(),
                LOG_WAIT.as_secs()
            )),
        }
    }

    fn save_theme(&self, scheme: Scheme) -> Result<String, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        save(located, scheme.name())
            .map(|f| f.display().to_string())
            .map_err(|d| d.cause)
    }
}

/// How long the view waits for a run's log.
const LOG_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The last `max` bytes of a regular file, from the first whole line in them. It never follows a
/// link and never waits on a pipe, because the path comes from the store.
fn tail(path: &Path, max: usize) -> std::io::Result<String> {
    use fastgate_base::fs::regular::{self, Refused};
    let mut file = regular::open(path)
        .map_err(|why| match why {
            Refused::NotRegular(kind) => {
                std::io::Error::other(format!("it is not a regular file ({kind})"))
            }
            Refused::TooLong => std::io::Error::other("the log is too long to read"),
            Refused::Failed(error) => error,
        })?
        .ok_or(std::io::ErrorKind::NotFound)?;
    let meta = file.metadata()?;
    let len = meta.len();
    let start = len.saturating_sub(max as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(max);
    file.take(max as u64).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok(match (start > 0, text.find('\n')) {
        (true, Some(at)) => text[at + 1..].to_owned(),
        _ => text,
    })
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
    fn bare_fastgate_opens_the_view_only_for_the_terminals_foreground_job() {
        assert!(
            leads(40, 40, Some(40)),
            "a command typed at an interactive prompt"
        );
        assert!(
            !leads(41, 40, Some(40)),
            "a command a script runs, in the script's group"
        );
        assert!(!leads(40, 40, Some(39)), "a job in the background");
        assert!(
            !leads(40, 40, None),
            "a terminal that is not its controlling terminal"
        );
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

    #[test]
    fn a_log_that_is_a_link_or_a_pipe_is_refused_without_waiting() {
        use rustix::fs::{FileType, Mode};
        let dir = tempfile::tempdir().expect("a folder");
        let real = dir.path().join("real.log");
        std::fs::write(&real, "secret\n").expect("write");
        let link = dir.path().join("t.log");
        std::os::unix::fs::symlink(&real, &link).expect("a link");
        assert!(tail(&link, 100).is_err(), "a link is not followed");
        let pipe = dir.path().join("p.log");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &pipe,
            FileType::Fifo,
            Mode::RUSR | Mode::WUSR,
            0,
        )
        .expect("a pipe");
        let refused = tail(&pipe, 100).expect_err("a pipe is not a log");
        assert!(
            refused.to_string().contains("not a regular file"),
            "{refused}"
        );
    }

    #[test]
    fn a_log_tail_starts_at_a_whole_line() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("t.log");
        std::fs::write(&path, "first line\nsecond line\nthird\n").expect("write");
        assert_eq!(tail(&path, 14).expect("read"), "third\n");
        assert_eq!(
            tail(&path, 1000).expect("read"),
            "first line\nsecond line\nthird\n"
        );
    }
}
