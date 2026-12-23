//! `fastgate setup`: a few machine-wide choices, each option saying what it means for the person,
//! the recommended one already picked. A person at a terminal gets one page for each choice; a
//! coding agent is never asked, because it cannot answer a screen, and gets its next steps instead;
//! `--yes` takes the choices without asking; `--json` lists them. `--welcome` also makes the home,
//! for the installer. It writes only fastgate's own files in its home, and only what the picks
//! change.

mod choices;
mod say;
mod write;

#[cfg(test)]
mod tests;

use super::load_args::HOME_VAR;
use crate::frame::spec::{Ctx, Doc, Example, Failure, Group, Outcome, Spec};
use choices::{Def, Machine, defs, label};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::starter::Starter;
use fastgate_diag::{Diagnostic, codes::cli as code};
use fastgate_tui::setup::{Ended, Form};
use serde::Serialize;
use write::{Change, Held, Now, changes, plan};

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
                does: "Pick the theme and the machine-wide settings, one page for each",
            },
            Example {
                run: "fastgate setup --welcome",
                does: "Make fastgate's home and open on a welcome page, as the installer does",
            },
            Example {
                run: "fastgate setup --yes",
                does: "Keep what is set and take the recommended choice for the rest, without asking",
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
            "Pick the live view's theme and a few machine-wide settings: the cores tests may use, \
             whether a run that is alone may use the rest too, the priority of builds and tests, \
             tips after a run, the room for stored passes, and, where the system has them, \
             cleaning old Rust builds and Rust builds in memory. Each choice has its own page: \
             every option says what it means for you, with a sketch of what it does on this \
             machine, and the recommended option, fastgate's default, is picked already. The \
             up and down arrows pick, Enter goes on, the left arrow goes back, r picks the \
             recommended option and Esc leaves. The last page shows every pick and what saving \
             would write. It writes only `fastgate.toml` and `tui.toml` in fastgate's home, \
             keeps their comments and other keys, and writes a setting only when your pick \
             differs from the file. With no terminal, or when a coding agent runs it, it asks \
             nothing and changes nothing; an agent gets its next steps. With `--json` it lists \
             every choice, its options and what is set now, and asks nothing.",
        )
        .arg(
            Arg::new("welcome")
                .long("welcome")
                .action(ArgAction::SetTrue)
                .help("Also make fastgate's home, and open on a welcome page: what the installer runs"),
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
    /// Not asked, because a coding agent started it.
    Agent,
}

fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let made = if m.get_flag("welcome") {
        Some(super::home::init::make()?)
    } else {
        None
    };
    let (ground, form) = ground()?;
    let yes = m.get_flag("yes");
    let agent = match Starter::of_this_process() {
        Starter::Agent { name, .. } => Some(name.as_str()),
        _ => None,
    };
    let (asked, form, saved, opens) = if !yes && agent.is_none() && super::tui::here(ctx.json) {
        let welcome = made
            .as_ref()
            .map(|(made, _)| say::welcome(made, form.choices.len()));
        ask_person(&ground, form, welcome)?
    } else if yes {
        (How::Yes, form, None, false)
    } else if agent.is_some() {
        (How::Agent, form, None, false)
    } else {
        (How::NotAsked, form, None, false)
    };
    let (changes, files) = match (asked, saved) {
        (How::Saved, Some(saved)) => saved?,
        (How::Yes, _) => {
            let changes = picks_changes(&ground.defs, &form, &ground.set);
            let files = write::write(&ground.located, &ground.now, &changes)?;
            (changes, files)
        }
        _ => (Vec::new(), Vec::new()),
    };
    let lead = made
        .as_ref()
        .map(|(made, _)| say::installed(made, agent))
        .unwrap_or_default();
    let said = Said { lead, agent, asked };
    let out = outcome(&said, &ground, &form, &changes, &files);
    let out = match made {
        Some((made, warnings)) => out.diagnostics(warnings).field("home", &made),
        None => out,
    };
    Ok(if opens { with_view(out) } else { out })
}

/// Opens the live view, as the last page offered, before the outcome is printed. Setup has saved
/// already, so a view that cannot open is a warning, not a failure.
fn with_view(out: Outcome) -> Outcome {
    match super::tui::view(false, super::tui::Opens::Now) {
        Ok(warnings) => out.diagnostics(warnings),
        Err(Failure(faults)) => out.diagnostics(faults.into_iter().map(|fault| {
            Diagnostic::warning(
                &code::TERMINAL,
                format!("the live view did not open: {}", fault.cause),
            )
        })),
    }
}

/// What the picks are read against and written to.
struct Ground {
    located: fastgate_store::Located,
    now: Now,
    defs: Vec<Def>,
    /// What the files hold now, one for each choice.
    set: Vec<Held>,
}

/// What the screen saved, once it saved: the changes and the files written.
type Saved = Result<(Vec<Change>, Vec<std::path::PathBuf>), Failure>;

/// Asks a person on this terminal, saving from the screen so its last page can say what was saved.
fn ask_person(
    ground: &Ground,
    form: Form,
    welcome: Option<fastgate_tui::setup::Welcome>,
) -> Result<(How, Form, Option<Saved>, bool), Failure> {
    let form = match welcome {
        Some(welcome) => form.welcoming(welcome),
        None => form,
    };
    let mut saved = None;
    let make_plan = |f: &Form| plan(&picks_changes(&ground.defs, f, &ground.set));
    let mut save = |f: &Form| {
        let changes = picks_changes(&ground.defs, f, &ground.set);
        let files = write::write(&ground.located, &ground.now, &changes);
        let done = say::done(&changes, &files);
        saved = Some(files.map(|files| (changes, files)));
        done
    };
    let asked = fastgate_tui::setup::ask(form.clone(), &make_plan, &mut save).map_err(ended)?;
    Ok(match asked {
        Ended::Closed(picked) => (How::Saved, picked, saved, false),
        Ended::Opens(picked) => (How::Saved, picked, saved, true),
        Ended::Left => (How::Left, form, None, false),
    })
}

/// What this system offers. Neither question can fail the command: a system that cannot say
/// whether it has memory disk room is offered no Rust builds in memory.
fn machine() -> Machine {
    let memory = fastgate_queue::machine::probe().ok();
    let free = match fastgate_queue::builds::NOT_OFFERED {
        Some(_) => None,
        None => fastgate_queue::builds::inventory(None)
            .ok()
            .map(|seen| seen.tmpfs_free_bytes),
    };
    Machine {
        cleans_builds: fastgate_lang_rust::builds::old::CLEANS,
        ram_gib: free.and_then(choices::ram_gib),
        threads: std::thread::available_parallelism()
            .ok()
            .and_then(|n| u64::try_from(n.get()).ok()),
        room_gib: free.map(|bytes| bytes >> 30),
        memory_gib: memory.as_ref().map(|seen| seen.memory_total >> 30),
        reserve_cpu: None,
        used_gib: memory
            .as_ref()
            .map(|seen| seen.memory_total.saturating_sub(seen.memory_available) >> 30),
    }
}

/// Every choice `fastgate setup` offers on this machine, each on what the files hold now: the
/// live view lists them and changes one at a time.
pub(crate) fn offered() -> Result<Vec<fastgate_tui::setup::Choice>, Failure> {
    Ok(ground()?.1.choices)
}

/// The keys of the global `fastgate.toml` that `fastgate setup` offers on this machine, named as
/// [`offered`] names its choices, so the live view edits them with setup's own choices.
#[cfg(feature = "schema")]
pub(crate) fn offered_keys() -> Vec<String> {
    let global = |def: &Def| match def.spot {
        choices::Spot::Global(key) => Some(key.to_string()),
        choices::Spot::View => None,
    };
    defs(&machine()).iter().filter_map(global).collect()
}

/// Saves one choice at option `picked`, as the setup screen would with every other choice left
/// as the files hold it, and gives back the files written. Nothing is written when the pick is
/// what the files hold already.
pub(crate) fn save_one(key: &str, picked: usize) -> Result<Vec<std::path::PathBuf>, Failure> {
    let (ground, form) = ground()?;
    save_in(ground, form, key, picked)
}

/// The keys to take out of the global file so that each of `keys` is on its recommended option: a
/// choice of setup stands for every key it changes, any other key for itself.
#[cfg(feature = "schema")]
pub(crate) fn recommended(keys: &[String]) -> Result<Vec<String>, Failure> {
    let (ground, form) = ground()?;
    Ok(recommended_in(&ground, form, keys))
}

#[cfg(any(feature = "schema", test))]
fn recommended_in(ground: &Ground, mut form: Form, keys: &[String]) -> Vec<String> {
    for choice in form.choices.iter_mut().filter(|c| keys.contains(&c.key)) {
        choice.picked = choice.recommended;
    }
    let mut out = write::removed(&picks_changes(&ground.defs, &form, &ground.set));
    let choices = &form.choices;
    let own = keys
        .iter()
        .filter(|key| choices.iter().all(|c| c.key != **key));
    out.extend(own.cloned());
    out
}

/// Saves one choice of `form` at option `picked`, every other one as `ground` holds it.
fn save_in(
    ground: Ground,
    mut form: Form,
    key: &str,
    picked: usize,
) -> Result<Vec<std::path::PathBuf>, Failure> {
    let choice = form.choices.iter_mut().find(|c| c.key == key);
    let choice = choice.ok_or_else(|| unreadable(format!("setup offers no `{key}` here")))?;
    if picked >= choice.options.len() {
        return Err(unreadable(format!("`{key}` has no option {picked}")).into());
    }
    choice.picked = picked;
    let changes = picks_changes(&ground.defs, &form, &ground.set);
    write::write(&ground.located, &ground.now, &changes)
}

/// The files, the choices on this machine and the form over them, read once.
fn ground() -> Result<(Ground, Form), Failure> {
    ground_at(fastgate_store::locate()?, machine())
}

fn ground_at(
    located: fastgate_store::Located,
    mut machine: Machine,
) -> Result<(Ground, Form), Failure> {
    let now = Now::read(&located.path)?;
    machine.reserve_cpu = now.reserve_cpu().map_err(unreadable)?;
    let mut defs = defs(&machine);
    let (form, set) = form(&mut defs, &now, &machine)?;
    let ground = Ground {
        located,
        now,
        defs,
        set,
    };
    Ok((ground, form))
}

/// The screen's form, each choice on what the files hold now, and what they hold.
fn form(defs: &mut [Def], now: &Now, machine: &Machine) -> Result<(Form, Vec<Held>), Failure> {
    let mut choices = Vec::new();
    let mut held = Vec::new();
    for def in defs.iter_mut() {
        let value = now.value(def.spot).map_err(unreadable)?;
        let also = match def.also {
            Some(spot) => now.value(spot).map_err(unreadable)?,
            None => None,
        };
        let picked = def.pick(value.as_ref(), also.as_ref(), machine);
        choices.push(def.choice(picked));
        held.push(Held { value, also });
    }
    Ok((Form::new(choices), held))
}

fn unreadable(why: String) -> Diagnostic {
    Diagnostic::error(
        &fastgate_diag::codes::config::WRONG_TYPE,
        format!("fastgate's settings cannot be read: {why}"),
    )
}

fn picks_changes(defs: &[Def], form: &Form, held: &[Held]) -> Vec<Change> {
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    changes(defs, &picked, held)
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

/// What the text says before the choices: what was installed, who started it and how it asked.
struct Said<'a> {
    lead: String,
    agent: Option<&'a str>,
    asked: How,
}

/// The options as the screen shows them: a shared row, such as `manual`, once, by its name and
/// the first and last of its values.
fn listed(def: &Def) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (index, option) in def.options.iter().enumerate() {
        let Some(row) = &option.row else {
            out.push(option.label.clone());
            continue;
        };
        let first =
            index == 0 || def.options[index - 1].row.as_ref().map(|r| &r.name) != Some(&row.name);
        if first {
            let last = def.options[index..]
                .iter()
                .take_while(|o| o.row.as_ref().map(|r| &r.name) == Some(&row.name))
                .last()
                .map_or(&option.label, |o| &o.label);
            out.push(format!("{}: {} to {}", row.name, option.label, last));
        }
    }
    out
}

/// What the files set for `def`, as a person reads it: the option a second key names, such as
/// passes turned off, else the value; `None` when they set nothing.
fn held_label(def: &Def, held: &Held) -> Option<String> {
    let by_also = held.also.as_ref().and_then(|also| {
        def.options
            .iter()
            .find(|o| o.also.as_ref() == Some(also))
            .map(|o| o.label.clone())
    });
    by_also.or_else(|| held.value.as_ref().map(label))
}

/// Every choice as the JSON document lists it.
fn shown(ground: &Ground, form: &Form) -> Vec<Shown> {
    ground
        .defs
        .iter()
        .zip(&form.choices)
        .zip(&ground.set)
        .map(|((def, choice), set)| Shown {
            key: def.spot.name(),
            title: def.title,
            helps: def.helps.clone(),
            options: listed(def),
            recommended: choice.options[choice.recommended].label.clone(),
            picked: choice.picked_label().to_owned(),
            set: held_label(def, set),
        })
        .collect()
}

fn outcome(
    said: &Said<'_>,
    ground: &Ground,
    form: &Form,
    changes: &[Change],
    files: &[std::path::PathBuf],
) -> Outcome {
    let shown = shown(ground, form);
    let written: Vec<String> = if files.is_empty() {
        Vec::new()
    } else {
        changes.iter().map(Change::line).collect()
    };
    Outcome::new()
        .text(said.lead.clone() + &text(said.asked, &shown, &written, files, said.agent))
        .field("asked", said.asked)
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

fn text(
    asked: How,
    shown: &[Shown],
    written: &[String],
    files: &[std::path::PathBuf],
    agent: Option<&str>,
) -> String {
    let mut out = String::new();
    match asked {
        How::Agent => return say::agent(agent.unwrap_or("a coding agent")),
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
