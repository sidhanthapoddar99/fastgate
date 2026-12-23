//! What `?` says on this page.

use super::ability::Ability;
use super::setting;
use crate::catalogue::Entry;
use crate::cx::Cx;
use fastgate_status::Switch;

pub(super) const ABOUT: &str = "The settings of the project at the top right, in each place a \
    person keeps them: global for every project on this machine, project for everyone who works \
    on it, and project local for this checkout alone. In force shows what wins, and where from.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Abilities",
        "`4 of 5 on` counts the ones that were checked. One that could not be checked is in \
         neither number.",
    ),
    (
        "From",
        "Where the value in force comes from: global, project, project local, a variable such \
         as FASTGATE_TIER, a flag, or `default` when nobody set it.",
    ),
    (
        "Here",
        "The value this page's file holds. `·` means the file does not set it, so the value \
         under it, or the default, is in force.",
    ),
    (
        "Recommended",
        "fastgate's own default. `✓ recommended` where this machine is on it; else the value to \
         take. `d` takes it for the row, `D` for every row after a list of what would change. \
         Where fastgate has none, such as a number of threads, the project decides.",
    ),
    (
        "+1",
        "The setting is also set in that many other places, which the one in force wins over.",
    ),
    (
        "Updates",
        "Once a day, while a person uses fastgate, it looks for a newer release and says so here \
         and beside its version at the top. It installs one only when you ask.",
    ),
    (
        "Projects",
        "Every project fastgate keeps something of here, temporary ones too. Space or a click on \
         `[ ]` chooses one, `a` every temporary one. `X` shows what a removal takes, and only a yes \
         there removes it. An active project cannot be chosen.",
    ),
    (
        "Theme",
        "On its row, Enter steps through nine themes and keeps your choice. With NO_COLOR set \
         the view has no colour.",
    ),
];

pub(super) fn ability(a: &Ability) -> Vec<(String, String)> {
    let mut said = Vec::new();
    if a.state == Switch::Unknown {
        said.push((
            "unknown".into(),
            format!("{}.", a.how.trim_end_matches('.')),
        ));
    }
    if let Some(command) = a.repair() {
        let how = format!(
            "`f` on the row, or Enter in its box, runs `{command}` in this terminal. The view \
             steps aside until it ends. It passes what you type on to the command and keeps none \
             of it."
        );
        said.push(("Turn it on".into(), how));
    }
    if let Some(own) = &a.own {
        said.push(("In detail".into(), own.clone()));
    }
    said
}

/// The setting as its file writes it, and what it does.
pub(super) fn entry(cx: &Cx<'_>, root: Option<&str>, entry: &Entry) -> Vec<(String, String)> {
    let mut said = Vec::new();
    for held in &entry.set {
        let from = setting::from(cx, root, held);
        said.push((from, format!("{} = {}", entry.key, held.value)));
    }
    if !entry.about.is_empty() {
        said.push(("What it does".into(), entry.about.clone()));
    }
    said
}
