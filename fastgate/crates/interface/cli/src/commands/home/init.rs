//! `fastgate home init`: creates the home with a settings file to fill in, and replaces nothing.

use crate::frame::spec::{Failure, Outcome};
use fastgate_base::fs::atomic;
use fastgate_tui::logo::{Terminal, drawn};
use serde::Serialize;
use std::path::PathBuf;

/// The settings file of a new home: comments only, so it changes no default.
const STARTER: &str = include_str!("starter.toml");

#[derive(Serialize)]
pub(crate) struct Made {
    pub(crate) path: PathBuf,
    source: fastgate_store::Source,
    /// Whether this command made the home, or found it there.
    pub(crate) created: bool,
    settings: PathBuf,
    settings_created: bool,
}

pub(super) fn run(json: bool) -> Result<Outcome, Failure> {
    let (made, warnings) = make()?;
    let logo = if json { None } else { logo() };
    Ok(Outcome::new()
        .text(logo.unwrap_or_default() + &text(&made))
        .diagnostics(warnings)
        .field("home", &made))
}

/// Makes the home and its settings file where they are missing, and says what it found.
pub(crate) fn make() -> Result<(Made, Vec<fastgate_diag::Diagnostic>), Failure> {
    let located = fastgate_store::locate()?;
    let created = fastgate_store::Home::existing(&located)?.is_none();
    let home = fastgate_store::Home::open(&located)?;
    let settings = home
        .root()
        .join(fastgate_workspace::config::global::GLOBAL_FILE);
    let (settings_created, _) = atomic::create_new(&settings, STARTER.as_bytes())?;
    let made = Made {
        path: home.root().to_owned(),
        source: located.source,
        created,
        settings,
        settings_created,
    };
    Ok((made, home.warnings().to_vec()))
}

fn text(made: &Made) -> String {
    let said = |created| if created { "created" } else { "already there" };
    format!(
        "fastgate {}\nhome: {} ({})\nsettings: {} ({})\n\nRun `fastgate init` in a project to start there.\n",
        crate::version::shown(),
        made.path.display(),
        said(made.created),
        made.settings.display(),
        said(made.settings_created),
    )
}

/// The logo, when a person is looking: a pipe or a file gets the words alone.
fn logo() -> Option<String> {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return None;
    }
    let (columns, rows) = fastgate_tui::run::size()?;
    let locale = locale();
    drawn(&Terminal {
        columns,
        rows,
        term: fastgate_base::env::display_term().0,
        locale: &locale,
    })
    .map(|art| art + "\n")
}

/// The locale that names the character set, or empty when none is set.
pub(crate) fn locale() -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default()
}
