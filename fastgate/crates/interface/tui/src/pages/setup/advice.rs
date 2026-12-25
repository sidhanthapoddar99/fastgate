//! What fastgate recommends for a row of the machine's page: its own default, read from the
//! setting itself, so no list of recommendations is kept by hand.

use crate::catalogue::{Catalogue, Entry, Kind, Layer, readable};
use crate::cx::Cx;
use crate::setup::Choice;
use crate::theme::Role;
use ratatui::text::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Advice {
    /// The machine's file is on the recommended value, or sets none, which means it.
    Taken,
    /// The recommended value, as a person reads it.
    Take(String),
    /// Nothing is recommended, and who decides.
    Decides(&'static str),
}

/// A recommended option that is not taken: the setting, what the file holds and what would hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Offer {
    pub(crate) key: String,
    pub(crate) title: String,
    pub(crate) now: String,
    pub(crate) to: String,
}

/// Every offer of the page, listed before they are taken, from the first one in view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Preview {
    pub(crate) offers: Vec<Offer>,
    pub(crate) top: usize,
}

/// fastgate's default for a setting. A list holds a person's own names, so an empty one is no
/// advice. A setting without a default that a project can set is the project's to decide; one
/// that only the machine's file holds is worked out by fastgate while it is unset.
pub(crate) fn of(entry: &Entry) -> Advice {
    let here = entry.at(Layer::Global);
    let machine_only = matches!(entry.files.as_slice(), [(Layer::Global, _)]);
    let decides = match machine_only {
        true => Advice::Decides("up to you"),
        false => Advice::Decides("up to project"),
    };
    if matches!(entry.kind, Kind::List | Kind::Other) || entry.file(Layer::Global).is_none() {
        return decides;
    }
    let said = |value: &str| readable(&entry.key, value);
    match (here, &entry.default) {
        (None, Some(_)) => Advice::Taken,
        (Some(held), Some(default)) if said(&held.value) == said(default) => Advice::Taken,
        (Some(_), Some(default)) => Advice::Take(said(default)),
        (None, None) if machine_only => Advice::Taken,
        (Some(_), None) if machine_only => Advice::Take("unset".to_owned()),
        (_, None) => decides,
    }
}

pub(crate) fn of_choice(choice: &Choice) -> Advice {
    match choice.picked == choice.recommended {
        true => Advice::Taken,
        false => Advice::Take(choice.options[choice.recommended].label.clone()),
    }
}

pub(crate) fn of_entry(entry: &Entry) -> Option<Offer> {
    let Advice::Take(to) = of(entry) else {
        return None;
    };
    let held = entry.at(Layer::Global)?;
    Some(Offer {
        key: entry.key.clone(),
        title: entry.key.clone(),
        now: readable(&entry.key, &held.value),
        to,
    })
}

/// Every recommended option of the machine's page that is not taken: setup's choices, then the
/// settings no choice stands for. The colours are a person's taste, so they are left out.
pub(crate) fn all(catalogue: &Catalogue, choices: &[Choice]) -> Vec<Offer> {
    let of_setup = choices.iter().filter(|c| !c.theme).filter_map(|c| {
        let Advice::Take(to) = of_choice(c) else {
            return None;
        };
        Some(Offer {
            key: c.key.clone(),
            title: c.title.clone(),
            now: c.picked_label().to_owned(),
            to,
        })
    });
    let offered = |e: &&Entry| {
        let key = e.setup.as_deref().unwrap_or(&e.key);
        !choices.iter().any(|c| c.key == key)
    };
    let settings = catalogue.entries.iter().filter(offered);
    of_setup.chain(settings.filter_map(of_entry)).collect()
}

/// The advice in the table. A setting nobody changed steps back, so what differs stands out.
pub(super) fn span(cx: &Cx<'_>, advice: &Advice, quiet: bool) -> Span<'static> {
    let t = cx.theme;
    match advice {
        Advice::Taken if quiet => t.span(Role::Dim, "✓ recommended"),
        Advice::Taken => t.span(Role::Ok, "✓ recommended"),
        Advice::Take(to) => t.span(Role::Text, to.clone()),
        Advice::Decides(who) => t.span(Role::Dim, *who),
    }
}
