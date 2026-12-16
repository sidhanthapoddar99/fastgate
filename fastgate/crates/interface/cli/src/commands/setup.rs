//! `fastgate setup`: a few machine-wide choices, each with what it does for the person and what it
//! costs, the recommended one already picked. On a terminal it asks them on one screen; `--yes`
//! takes them without asking; `--json` lists them. It writes only fastgate's own files in its home,
//! and only what the picks change.

mod choices;
mod write;

#[cfg(test)]
mod tests;

use super::load_args::HOME_VAR;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use choices::{Def, Machine, defs, label};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_tui::setup::Form;
use fastgate_workspace::config::edit::Setting;
use serde::Serialize;
use write::{Change, Now, changes, plan};

pub(crate) const SPEC: Spec = Spec {
    name: "setup",
    group: Group::Setup,
    project: crate::frame::spec::Project::Anywhere,
    command,
    run,
    docs: &[Doc {
        path: "setup",
        examples: &[
            Example {
                run: "fastgate setup",
                does: "Pick the theme and the machine-wide settings on one screen",
            },
            Example {
                run: "fastgate setup --yes",
                does: "Keep what is set and take the recommended choice for the rest, without asking",
            },
            Example {
                run: "fastgate setup --json",
                does: "List every choice, its options and what is set now, changing nothing",
            },
        ],
        failing: &[Example {
            run: "FASTGATE_HOME= fastgate setup --yes",
            does: "Exit 2: FASTGATE_HOME is set but empty",
        }],
        related: &["tui theme", "config show", "home init", "doctor"],
        schema: Some(include_str!("../../../../../schemas/commands/setup.json")),
        env: Some(&[HOME_VAR]),
        ..Doc::EMPTY
    }],
    env: &[HOME_VAR],
};

/// How to teach a coding agent fastgate. Setup never edits an agent's own settings.
fn skill() -> String {
    use crate::commands::help::nudge::{MARKETPLACE, NPX};
    format!(
        "To teach your coding agent fastgate, add the marketplace {MARKETPLACE} and install \
         fastgate from it in Claude Code or Codex, or run `{NPX}` for Cursor, Gemini CLI and others."
    )
}

fn command() -> Command {
    Command::new("setup")
        .about("Pick the live view's theme and fastgate's machine-wide settings")
        .long_about(
            "Pick the live view's theme and a few machine-wide settings: the cores kept free, \
             tips after a run, the room for stored passes, and, where the system has them, \
             cleaning old Rust builds and Rust builds in memory. Each choice says what it does \
             for you and what it costs, and the recommended option, fastgate's default, is \
             picked already. Arrows move, space or the left and right arrows change a choice, \
             r picks every recommended option, Enter saves and Esc leaves. The screen shows \
             what saving would write. It writes only `fastgate.toml` and `tui.toml` in \
             fastgate's home, keeps their comments and other keys, and writes a setting only \
             when your pick differs from the file. With no terminal it asks nothing and changes \
             nothing.",
        )
        .arg(
            Arg::new("yes")
                .long("yes")
                .short('y')
                .action(ArgAction::SetTrue)
                .help("Ask nothing: keep every setting already set and take the recommended option for the rest"),
        )
}

/// How the picks were made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum How {
    /// Asked on the terminal and saved.
    Saved,
    /// Asked on the terminal and left: nothing written.
    Left,
    /// `--yes`: taken without asking.
    Yes,
    /// Not asked, because there is no terminal or the answer is a JSON document.
    NotAsked,
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let located = fastgate_store::locate()?;
    let now = Now::read(&located.path)?;
    let mut defs = defs(machine());
    let (form, set) = form(&mut defs, &now)?;
    let yes = m.get_flag("yes");
    let asks = !yes && super::tui::here(ctx.json);
    let (asked, form) = if asks {
        let make_plan = |f: &Form| plan(&picks_changes(&defs, f, &set));
        match fastgate_tui::setup::ask(form.clone(), &make_plan).map_err(ended)? {
            Some(saved) => (How::Saved, saved),
            None => (How::Left, form),
        }
    } else if yes {
        (How::Yes, form)
    } else {
        (How::NotAsked, form)
    };
    let changes = match asked {
        How::Saved | How::Yes => picks_changes(&defs, &form, &set),
        How::Left | How::NotAsked => Vec::new(),
    };
    let files = write::write(&located, &now, &changes)?;
    Ok(outcome(asked, &defs, &form, &set, &changes, &files))
}

/// What this system offers. Neither question can fail the command: a system that cannot say
/// whether it has memory disk room is offered no Rust builds in memory.
fn machine() -> Machine {
    let ram_gib = match fastgate_queue::builds::NOT_OFFERED {
        Some(_) => None,
        None => fastgate_queue::builds::inventory(None)
            .ok()
            .and_then(|seen| choices::ram_gib(seen.tmpfs_free_bytes)),
    };
    Machine {
        cleans_builds: fastgate_lang_rust::builds::old::CLEANS,
        ram_gib,
    }
}

/// The screen's form, each choice on what the files hold now, and what they hold.
fn form(defs: &mut [Def], now: &Now) -> Result<(Form, Vec<Option<Setting>>), Failure> {
    let mut choices = Vec::new();
    let mut set = Vec::new();
    for def in defs.iter_mut() {
        let value = now.value(def.spot).map_err(|why| {
            Diagnostic::error(
                &fastgate_diag::codes::config::WRONG_TYPE,
                format!("fastgate's settings cannot be read: {why}"),
            )
        })?;
        let picked = def.pick(value.as_ref());
        choices.push(def.choice(picked));
        set.push(value);
    }
    Ok((Form::new(choices), set))
}

fn picks_changes(defs: &[Def], form: &Form, set: &[Option<Setting>]) -> Vec<Change> {
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    changes(defs, &picked, set)
}

fn ended(e: std::io::Error) -> Failure {
    Diagnostic::error(&code::TERMINAL, format!("the setup screen ended: {e}")).into()
}

/// One choice in the JSON document.
#[derive(Debug, Serialize)]
struct Shown {
    key: String,
    title: &'static str,
    helps: String,
    options: Vec<String>,
    recommended: String,
    picked: String,
    /// What the file sets, as a person reads it; `None` when it sets nothing.
    set: Option<String>,
}

fn outcome(
    asked: How,
    defs: &[Def],
    form: &Form,
    set: &[Option<Setting>],
    changes: &[Change],
    files: &[std::path::PathBuf],
) -> Outcome {
    let shown: Vec<Shown> = defs
        .iter()
        .zip(&form.choices)
        .zip(set)
        .map(|((def, choice), set)| Shown {
            key: def.spot.name(),
            title: def.title,
            helps: def.helps.clone(),
            options: choice.options.clone(),
            recommended: choice.options[choice.recommended].clone(),
            picked: choice.picked_label().to_owned(),
            set: set.as_ref().map(label),
        })
        .collect();
    let written: Vec<String> = if files.is_empty() {
        Vec::new()
    } else {
        changes.iter().map(Change::line).collect()
    };
    Outcome::new()
        .text(text(asked, &shown, &written, files))
        .field("asked", asked)
        .field("choices", shown)
        .field("written", written)
        .field(
            "files",
            files
                .iter()
                .map(|f| f.display().to_string())
                .collect::<Vec<_>>(),
        )
        .field("skill", skill())
}

fn text(asked: How, shown: &[Shown], written: &[String], files: &[std::path::PathBuf]) -> String {
    let mut out = String::new();
    match asked {
        How::NotAsked => {
            out.push_str("fastgate setup: no terminal to ask on, so nothing was changed.\n");
            for s in shown {
                out.push_str(&format!("  {}: {} ({})\n", s.key, s.picked, s.title));
            }
            out.push_str(
                "Run `fastgate setup` in a terminal to pick these, or `fastgate setup --yes` to \
                 keep the recommended ones.\n",
            );
        }
        How::Left => out.push_str("fastgate setup: left, so nothing was changed.\n"),
        How::Saved | How::Yes if written.is_empty() => out.push_str(
            "fastgate setup: nothing to write; every choice is as set, or fastgate's default.\n",
        ),
        How::Saved | How::Yes => {
            out.push_str("fastgate setup: saved\n");
            for line in written {
                out.push_str(&format!("  {line}\n"));
            }
            let names: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
            out.push_str(&format!("in {}\n", names.join(" and ")));
        }
    }
    out.push_str(&skill());
    out.push('\n');
    out
}
