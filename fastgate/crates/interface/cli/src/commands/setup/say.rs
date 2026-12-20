//! What setup says around the choices: the welcome page of a new install, the last page after
//! saving, and the next steps of a coding agent, which is never asked.

use super::write::Change;
use crate::commands::help::nudge::{self, MARKETPLACE, NPX};
use crate::commands::home::init::{Made, locale};
use crate::frame::spec::Failure;
use fastgate_tui::setup::{Section, Welcome};
use std::path::PathBuf;

/// The first page of a new install: what is installed where, and what the pages ask.
pub(super) fn welcome(made: &Made, choices: usize) -> Welcome {
    let mut installed = vec![
        format!("Program: {}", program()),
        format!("Home: {} ({})", made.path.display(), found(made.created)),
    ];
    installed
        .push("The home keeps the settings, the stored passes and the record of every run.".into());
    Welcome {
        sections: vec![
            Section {
                title: format!("fastgate {} is installed", crate::version::shown()),
                lines: installed,
            },
            Section {
                title: "Setup".into(),
                lines: vec![
                    format!(
                        "{choices} short questions about this machine, one on each page. Each \
                         option says what it means for you, and the recommended one is picked \
                         already, so Enter through them is fine."
                    ),
                    "Nothing is saved until the last page. `fastgate setup` asks again at any \
                     time."
                        .into(),
                ],
            },
        ],
        term: fastgate_base::env::display_term().0.to_owned(),
        locale: locale(),
    }
}

/// The last page: what was saved, how to start in a project, and how to teach a coding agent.
pub(super) fn done(changes: &[Change], files: &Result<Vec<PathBuf>, Failure>) -> Vec<Section> {
    let saved = match files {
        Ok(files) if files.is_empty() => Section {
            title: "Nothing to save".into(),
            lines: vec![
                "Every choice is as set, or fastgate's default, so no file changed.".into(),
            ],
        },
        Ok(files) => Section {
            title: "Saved".into(),
            lines: changes
                .iter()
                .map(Change::line)
                .chain(files.iter().map(|f| format!("in {}", f.display())))
                .collect(),
        },
        Err(failure) => Section {
            title: "Not saved".into(),
            lines: failure.0.iter().map(|d| d.cause.clone()).collect(),
        },
    };
    vec![
        saved,
        Section {
            title: "Start in a project".into(),
            lines: vec![
                "`fastgate init` in a project writes its first `fastgate.toml` from its manifests."
                    .into(),
                "`fastgate run` runs what a change needs; `fastgate tui` shows every run on this \
                 machine."
                    .into(),
            ],
        },
        teach(),
    ]
}

/// How to teach a coding agent fastgate, and what to ask it then.
fn teach() -> Section {
    Section {
        title: "Teach your coding agent".into(),
        lines: vec![
            format!(
                "Claude Code or Codex: add the marketplace `{MARKETPLACE}`, then install fastgate from it."
            ),
            format!("Cursor, Gemini CLI and others: `{NPX}`"),
            "Then ask your agent: \"Set up fastgate in this project.\"".into(),
        ],
    }
}

/// What `--welcome` says first in plain text: what was installed, and for an agent, why it was
/// not asked.
pub(super) fn installed(made: &Made, agent: Option<&str>) -> String {
    let mut out = format!(
        "fastgate {} is installed: {}\nhome: {} ({})\n",
        crate::version::shown(),
        program(),
        made.path.display(),
        found(made.created),
    );
    if agent.is_some() {
        out.push('\n');
    }
    out
}

/// The next steps of a coding agent, which setup never asks.
pub(super) fn agent(name: &str) -> String {
    let skill = nudge::for_this_process().map_or_else(
        || format!("Install the fastgate skill if {name} lacks it: {NPX}"),
        |n| n.line().to_owned(),
    );
    format!(
        "{name} started setup, so it asked nothing and changed nothing: fastgate uses its \
         recommended settings. Tell the user that `fastgate setup` in their own terminal picks \
         the theme and the machine's settings.\n\
         \n\
         Next steps:\n\
         1. {skill}\n\
         2. In the project, run `fastgate init`, which writes its first fastgate.toml, then \
         `fastgate run` after each change.\n\
         3. `fastgate --skill` prints a short guide to fastgate at any time.\n"
    )
}

fn found(created: bool) -> &'static str {
    if created { "created" } else { "already there" }
}

/// Where this program is, as the person would type it, or its name when that cannot be read.
fn program() -> String {
    fastgate_base::own_program::own()
        .map(|own| own.path.display().to_string())
        .unwrap_or_else(|_| "fastgate".into())
}
