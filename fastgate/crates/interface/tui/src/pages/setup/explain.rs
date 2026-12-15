//! What `?` says on this page.

use super::ability::Ability;
use super::setting;
use crate::cx::Cx;
use fastgate_status::{ConfigRow, Switch};

pub(super) const ABOUT: &str = "The abilities are what this machine lets fastgate do. The \
    settings are those in force in the folder at the top right, whoever set them.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Abilities",
        "`4 of 5 on` counts the ones that were checked. One that could not be checked is in \
         neither number.",
    ),
    (
        "Set in",
        "The file and the line that decide the value. `default` means that nobody set it.",
    ),
    (
        "hidden",
        "A name such as TOKEN says that the value may be a secret, so it is never shown.",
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
    if let Some(own) = &a.own {
        said.push(("In detail".into(), own.clone()));
    }
    said
}

pub(super) fn setting(cx: &Cx<'_>, row: &ConfigRow) -> Vec<(String, String)> {
    // The table has yes, none and sizes in place of what stands in the file.
    let mut said = vec![(
        "As written".to_owned(),
        match setting::value(row).starts_with("hidden") {
            true => format!("{}, with a value that is hidden here", row.key),
            false => format!("{} = {}", row.key, row.value),
        },
    )];
    match cx.facts.abouts.get(&row.key) {
        Some(Ok(text)) => said.push(("What it does".into(), text.clone())),
        Some(Err(why)) => said.push(("What it does".into(), format!("unknown: {why}"))),
        None => {}
    }
    said
}
