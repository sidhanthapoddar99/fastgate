//! `fastgate home init`: creates the home with a settings file to fill in, and replaces nothing.

use crate::frame::spec::{Failure, Outcome};
use fastgate_base::config_files::MAIN;
use fastgate_base::fs::atomic;
use fastgate_tui::logo::{Terminal, drawn};
use fastgate_workspace::config::form::home::{old_alone, wants_migration};
use serde::Serialize;
use std::path::PathBuf;

/// The settings file of a new home: comments only, so it changes no default.
const STARTER: &str = include_str!("starter.yaml");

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
    let mut warnings = home.warnings().to_vec();
    let old = old_alone(home.root());
    // A new file beside the old one would stand in the way of the one that is made from it.
    let (settings, settings_created) = match old {
        Some(old) => {
            warnings.push(wants_migration(&old));
            (old, false)
        }
        None => {
            let settings = home.root().join(MAIN);
            let (created, _) = atomic::create_new(&settings, STARTER.as_bytes())?;
            (settings, created)
        }
    };
    let made = Made {
        path: home.root().to_owned(),
        source: located.source,
        created,
        settings,
        settings_created,
    };
    Ok((made, warnings))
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

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::form::home::faults;

    /// It changes nothing, and each setting in it works once its `#` is gone.
    #[test]
    fn every_setting_the_new_settings_file_offers_is_one_fastgate_reads() {
        let setting = |line: &str| {
            let line = line.strip_prefix("# ").unwrap_or(line);
            let key = line.trim_start().split(':').next().unwrap_or_default();
            let word = |c: char| c.is_ascii_lowercase() || c == '-';
            (line.contains(':') && key.chars().all(word)).then(|| format!("{line}\n"))
        };
        let used: String = STARTER.lines().filter_map(setting).collect();
        assert_eq!(used.lines().count(), 8, "{used}");
        for text in [STARTER, &used] {
            let faults = faults(text, MAIN.as_ref());
            assert!(faults.is_empty(), "{text}: {faults:#?}");
        }
        assert!(
            STARTER
                .lines()
                .all(|line| line.is_empty() || line.starts_with('#'))
        );
    }
}
