//! `fast-gate tui`: the live view, a full-screen view of the machine status document. Bare
//! `fast-gate` opens it too when stdin and stdout are a terminal. `fast-gate tui theme`: its
//! colour theme, saved in the global config.

use super::load_args::{CONFIG_VARS, HOME_VAR, process_options};
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::cli as code};
use fast_gate_status::{Disk, Gatherer, Setup, Status};
use fast_gate_tui::Scheme;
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
                    run: "fast-gate tui --help",
                    does: "What the live view shows and its keys",
                },
                Example {
                    run: "fast-gate tui theme",
                    does: "The live view's colour theme and the ones on offer",
                },
            ],
            failing: &[Example {
                run: "fast-gate tui",
                does: "Exit 3: stdin and stdout are not a terminal, so the view cannot open",
            }],
            related: &["status --machine", "queue"],
            ..Doc::EMPTY
        },
        Doc {
            path: "tui theme",
            examples: &[
                Example {
                    run: "fast-gate tui theme",
                    does: "Show the saved theme and every theme on offer",
                },
                Example {
                    run: "fast-gate tui theme blue",
                    does: "Save blue as the live view's theme",
                },
            ],
            failing: &[Example {
                run: "fast-gate tui theme pink",
                does: "Exit 2: no theme has that name",
            }],
            related: &["tui", "config show"],
            schema: Some(include_str!("../../../../schemas/commands/tui-theme.json")),
            env: Some(&[HOME_VAR]),
            ..Doc::EMPTY
        },
    ],
    env: CONFIG_VARS,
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
            "Open the live view, a full-screen view of `fast-gate status --machine` that reads it \
             again about once a second. It only reads: each change is a fast-gate command, and \
             Settings names the command for each capability. A value that could not be read \
             shows as unknown, never 0. It needs stdin and stdout to be a terminal; an agent or a \
             script reads `fast-gate status --machine --json` instead. Bare `fast-gate` opens it \
             too when both are a terminal.\n\n{KEYS}"
        ))
        .subcommand(
            Command::new("theme")
                .about("Show or save the live view's colour theme")
                .long_about(
                    "Show the live view's colour theme, or save one in the global config.toml \
                     as `[tui] theme`. Saving keeps the file's comments and every other key. A \
                     saved name that is not a theme draws violet.",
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
    let located = fast_gate_home::locate().map_err(|d| d.cause);
    let home = located.as_ref().map(|l| l.path.clone()).map_err(Clone::clone);
    let folder = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let scheme = home
        .as_ref()
        .ok()
        .and_then(|h| saved(h).ok().flatten())
        .and_then(|name| Scheme::named(&name))
        .unwrap_or(Scheme::Violet);
    let source = Live(Gatherer::new(Setup {
        home: home.clone(),
        folder,
        config: Some(options),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        disk: Disk::Background,
    }));
    fast_gate_tui::run(source, &Local { located }, scheme).map_err(|e| {
        Diagnostic::error(&code::TERMINAL, format!("the live view could not use the terminal: {e}"))
    })?;
    Ok(Outcome::new().diagnostics(warnings))
}

/// The theme name saved in the global config, if any.
fn saved(home: &Path) -> Result<Option<String>, Failure> {
    let global = fast_gate_config::load_global(home).map_err(Failure)?;
    Ok(global.global.tui.theme.map(|t| t.value))
}

fn theme(name: Option<&str>) -> Result<Outcome, Failure> {
    let located = fast_gate_home::locate()?;
    let themes: Vec<&str> = Scheme::ALL.iter().map(|s| s.name()).collect();
    let Some(name) = name else {
        let saved = saved(&located.path)?;
        let draws = saved.as_deref().and_then(Scheme::named).unwrap_or(Scheme::Violet);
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

/// Saves `name` as the theme in the global config, creating the home on first use.
fn save(located: &fast_gate_home::Located, name: &str) -> fast_gate_diag::Result<PathBuf> {
    let home = fast_gate_home::Home::open(located)?;
    fast_gate_config::save::set_global(home.root(), "tui", "theme", name)
}

/// The gatherer, on the view's reader thread.
struct Live(Gatherer);

impl fast_gate_tui::Source for Live {
    fn status(&mut self) -> Status {
        self.0.gather()
    }
    fn refresh(&mut self) {
        self.0.refresh_all();
    }
}

/// What the view may ask: a log's end, and the same theme save `tui theme` does.
struct Local {
    located: Result<fast_gate_home::Located, String>,
}

impl fast_gate_tui::Actions for Local {
    fn log(&self, path: &Path, max: usize) -> Result<String, String> {
        tail(path, max).map_err(|e| format!("{} could not be read: {e}", path.display()))
    }

    fn save_theme(&self, scheme: Scheme) -> Result<String, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        save(located, scheme.name())
            .map(|f| f.display().to_string())
            .map_err(|d| d.cause)
    }
}

/// The last `max` bytes of a file, from the first whole line in them.
fn tail(path: &Path, max: usize) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_opens_only_for_a_person_at_a_terminal() {
        assert!(can_open(false, true, true));
        assert!(!can_open(true, true, true), "--json wants a document");
        assert!(!can_open(false, false, true), "no keys can reach it");
        assert!(!can_open(false, true, false), "its output goes to a pipe or a file");
    }

    #[test]
    fn a_log_tail_starts_at_a_whole_line() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("t.log");
        std::fs::write(&path, "first line\nsecond line\nthird\n").expect("write");
        assert_eq!(tail(&path, 14).expect("read"), "third\n");
        assert_eq!(tail(&path, 1000).expect("read"), "first line\nsecond line\nthird\n");
    }
}
