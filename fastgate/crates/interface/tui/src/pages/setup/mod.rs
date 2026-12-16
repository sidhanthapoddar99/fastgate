//! The Setup page: what this machine lets fastgate do, and the settings in force in the folder
//! in view, each with the place that set it.

mod ability;
mod detail;
mod explain;
mod look;
mod rows;
pub(super) mod setting;
mod tiles;

use crate::cx::Offered;
use crate::cx::{Cx, Gap, Width};
use crate::pages::{Copied, Detail, Enter, Fixed, Item, PageModel, Room, RowKey, Section, Tile};
use crate::setup::Choice;
use ability::Ability;
use fastgate_status::{ConfigRow, ConfigView, Switch};
use ratatui::text::Line;
use setting::Layer;

/// Says everything about the settings, also why they do not load.
const SHOW: &str = "fastgate config show";

fn explain(key: &str) -> String {
    format!("fastgate config explain {key}")
}

/// Which of the settings a setup page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shelf {
    /// What the machine lets fastgate do, the view's theme and the home's settings.
    Machine,
    /// The settings the project's shared files set.
    Project,
    /// The settings of the person's own files in this checkout.
    Local,
    /// Every setting in force, defaults included.
    All,
}

impl Shelf {
    /// Whether this page lists a setting of that layer.
    fn holds(self, layer: Layer) -> bool {
        match self {
            Self::Machine => layer == Layer::Machine,
            Self::Project => layer == Layer::Project,
            Self::Local => layer == Layer::Local,
            Self::All => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Ability(usize),
    /// Everything that is on, in one row.
    Folded,
    /// The theme of this view, until setup's choices are read. Enter changes it.
    Theme,
    /// A choice that setup offers, by its place among them. Enter opens its options.
    Choice(usize),
    /// Why setup's choices are not listed yet.
    Offer,
    /// A warning of the settings.
    Warning(usize),
    /// Why there are no settings.
    Missing,
    /// A setting, by its place among the settings.
    Setting(usize),
}

impl Place {
    /// The section it stands in.
    fn group(self) -> usize {
        match self {
            Self::Ability(_) | Self::Folded => 0,
            Self::Theme | Self::Choice(_) | Self::Offer => 1,
            Self::Warning(_) | Self::Missing => 2,
            Self::Setting(_) => 3,
        }
    }
}

struct Setup {
    shelf: Shelf,
    abilities: Vec<Ability>,
    /// What setup offers, on the machine's page once it is read.
    choices: Vec<Choice>,
    /// The rows of the config, each list as one.
    settings: Vec<ConfigRow>,
    places: Vec<Place>,
    gap: Option<Gap>,
}

pub(crate) fn model(cx: &Cx<'_>, shelf: Shelf) -> (Fixed, Box<dyn PageModel>) {
    let abilities = ability::all(cx);
    let choices = match (shelf, cx.offered) {
        (Shelf::Machine, Offered::Read(choices)) => choices.clone(),
        _ => Vec::new(),
    };
    let mut places = match shelf {
        Shelf::Machine => machine_places(cx, &abilities, &choices),
        _ => Vec::new(),
    };
    let mut settings = Vec::new();
    // The machine's page is about the machine, so the project's settings failing to load is
    // said on the other pages.
    let gap = match cx.config() {
        Err(gap) if shelf == Shelf::Machine => Some(gap),
        Err(gap) => {
            places.push(Place::Missing);
            Some(gap)
        }
        Ok(config) => {
            if shelf != Shelf::Machine {
                places.extend((0..config.warnings.len()).map(Place::Warning));
            }
            settings = setting::all(config);
            // A setting that a choice above changes is listed once, as the choice.
            let chosen = |row: &ConfigRow| choices.iter().any(|c| c.key == row.key);
            settings.retain(|row| shelf.holds(Layer::of(config, row)) && !chosen(row));
            places.extend((0..settings.len()).map(Place::Setting));
            None
        }
    };
    let setup = Setup {
        shelf,
        abilities,
        choices,
        settings,
        places,
        gap,
    };
    let fixed = Fixed {
        items: setup.places.iter().map(|p| setup.item(cx, *p)).collect(),
        sorts: &[],
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    (fixed, Box::new(setup))
}

/// The abilities, folded where they would not fit, then setup's choices, or the theme and why
/// they are not there yet.
fn machine_places(cx: &Cx<'_>, abilities: &[Ability], choices: &[Choice]) -> Vec<Place> {
    let on = abilities.iter().filter(|a| a.state == Switch::On).count();
    // A small screen folds what is on into one row. A narrow list beside the detail has rows.
    let fold = cx.page == Width::Compact && on > 1;
    let shown = if fold {
        abilities.len() - on
    } else {
        abilities.len()
    };
    let mut places: Vec<Place> = (0..shown).map(Place::Ability).collect();
    places.extend(fold.then_some(Place::Folded));
    match choices.is_empty() {
        true => places.extend([Place::Theme, Place::Offer]),
        false => places.extend((0..choices.len()).map(Place::Choice)),
    }
    places
}

impl Setup {
    fn item(&self, cx: &Cx<'_>, place: Place) -> Item {
        let (key, find) = match place {
            Place::Ability(at) => {
                let a = &self.abilities[at];
                let find = format!("{} {} {}", detail::word(a.state), a.title, a.how);
                (RowKey(format!("ability:{}", a.name)), find)
            }
            Place::Folded => {
                let on = self.abilities.iter().filter(|a| a.state == Switch::On);
                let find: String = on.map(|a| format!(" {} {}", a.title, a.how)).collect();
                (RowKey("ability:on".into()), format!("on{find}"))
            }
            Place::Theme => {
                let find = format!("look theme colour color {}", cx.theme.scheme.name());
                (RowKey("theme".into()), find)
            }
            Place::Choice(at) => {
                let c = &self.choices[at];
                let find = format!("{} {} {} {}", c.title, c.short, c.key, c.picked_label());
                (RowKey(format!("choice:{}", c.key)), find)
            }
            Place::Offer => (RowKey("choice:none".into()), "setup choices".into()),
            Place::Warning(at) => {
                let text = warning(cx, at).unwrap_or_default();
                (RowKey(format!("warning:{at}")), format!("! {text}"))
            }
            Place::Missing => (RowKey("warning:none".into()), "settings".into()),
            Place::Setting(at) => {
                let row = &self.settings[at];
                let place = cx.config().map(|config| setting::place(cx, config, row));
                let (value, place) = (setting::value(row), place.unwrap_or_default());
                let find = format!("{} {value} {place}", row.key);
                (RowKey::setting(&row.key), find)
            }
        };
        Item {
            key,
            group: place.group(),
            find: find.to_lowercase(),
            vals: Vec::new(),
        }
    }

    fn place(&self, at: usize) -> Option<Place> {
        self.places.get(at).copied()
    }

    fn setting<'a>(&'a self, cx: &Cx<'a>, at: usize) -> Option<(&'a ConfigView, &'a ConfigRow)> {
        Some((cx.config().ok()?, self.settings.get(at)?))
    }

    fn missing(&self) -> (&'static str, String) {
        self.gap
            .as_ref()
            .map_or_else(Default::default, detail::missing)
    }
}

fn warning<'a>(cx: &Cx<'a>, at: usize) -> Option<&'a str> {
    cx.config().ok()?.warnings.get(at).map(String::as_str)
}

impl PageModel for Setup {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::all(self, cx)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        rows::sections(self, cx)
    }

    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>> {
        let place = self.place(at);
        place.map_or_else(Vec::new, |place| rows::cells(self, cx, place, widths))
    }

    /// The machine's page always has the theme. The others say where their settings would go.
    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        detail::no_settings(cx, self.shelf)
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        match self.place(at) {
            Some(Place::Ability(at)) => detail::ability(cx, &self.abilities[at], room),
            Some(Place::Folded) => detail::folded(cx, &self.abilities, room),
            Some(Place::Theme) => look::detail(cx, room),
            Some(Place::Choice(at)) => look::choice_detail(cx, &self.choices[at], room),
            Some(Place::Offer) => look::offer_detail(cx, room),
            Some(Place::Warning(at)) => {
                let text = warning(cx, at).unwrap_or_default();
                detail::note(cx, "A warning about the settings", text, room)
            }
            Some(Place::Missing) => {
                let (title, why) = self.missing();
                detail::note(cx, title, &why, room)
            }
            Some(Place::Setting(at)) if let Some((config, row)) = self.setting(cx, at) => {
                detail::setting(cx, config, row, room)
            }
            _ => Detail::default(),
        }
    }

    /// The theme's own row changes it. Every other row opens its own page, because the list has
    /// no detail beside it.
    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        match at.and_then(|at| self.place(at)) {
            Some(Place::Theme) => Enter::NextTheme,
            Some(Place::Choice(at)) => Enter::Choose(self.choices[at].key.clone()),
            Some(_) => Enter::Setting,
            None => Enter::Nothing,
        }
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        let text = match self.place(at) {
            Some(Place::Ability(at)) => match &self.abilities[at] {
                a if a.state == Switch::On => return Copied::Nothing("It is on already.".into()),
                a => match &a.enable {
                    Some(command) => command.clone(),
                    None => return Copied::Nothing("No command turns it on.".into()),
                },
            },
            Some(Place::Folded) => return Copied::Nothing("They are on already.".into()),
            Some(Place::Theme) => format!("fastgate tui theme {}", cx.theme.scheme.name()),
            Some(Place::Choice(_) | Place::Offer) => "fastgate setup".into(),
            Some(Place::Setting(at)) => explain(&self.settings[at].key),
            Some(Place::Warning(_) | Place::Missing) | None => SHOW.into(),
        };
        Copied::Text {
            text,
            folder: None,
            note: None,
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        match at.and_then(|at| self.place(at)) {
            Some(Place::Ability(at)) => explain::ability(&self.abilities[at]),
            Some(Place::Setting(at)) => explain::setting(cx, &self.settings[at]),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests;
