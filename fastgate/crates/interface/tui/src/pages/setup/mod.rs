//! The Setup page: what this machine lets fastgate do, and the settings in force in the folder
//! in view, each with the place that set it.

mod ability;
mod detail;
mod explain;
mod look;
mod rows;
pub(super) mod setting;
mod tiles;

use crate::catalogue::{Catalogue, Entry, Layer};
use crate::cx::{Catalogued, Cx, Offered, Width};
use crate::pages::{Copied, Detail, Enter, Fixed, Item, PageModel, Room, RowKey, Section, Tile};
use crate::setup::Choice;
use ability::Ability;
use fastgate_status::Switch;
use ratatui::text::Line;

/// Says everything about the settings, also why they do not load.
const SHOW: &str = "fastgate config show";

fn explain(key: &str) -> String {
    format!("fastgate config explain {key}")
}

/// Which of the settings a settings page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shelf {
    /// What the machine lets fastgate do, setup's choices and the home's settings.
    Machine,
    /// The settings of the project's shared file.
    Project,
    /// The settings of the person's own file in this checkout.
    Local,
    /// Every setting in force, defaults included. It changes nothing.
    All,
}

impl Shelf {
    /// The layer whose file the page writes; `None` for the page that only shows.
    pub(crate) fn layer(self) -> Option<Layer> {
        match self {
            Self::Machine => Some(Layer::Global),
            Self::Project => Some(Layer::Project),
            Self::Local => Some(Layer::Local),
            Self::All => None,
        }
    }

    /// Whether the page lists this setting.
    fn holds(self, entry: &Entry) -> bool {
        self.layer()
            .is_none_or(|layer| entry.layers.contains(&layer))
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
    /// Why there are no settings to list: they are being read, could not be, or need a project.
    Said,
    /// A layer that could not be read, by its place among the catalogue's problems.
    Problem(usize),
    /// A setting, by its place among the page's entries.
    Entry(usize),
}

/// The sections before the settings' own: the abilities, setup's choices, and what is wrong.
const FIRST_GROUP: usize = 3;

/// Why the page has no settings to list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    Reading,
    Failed(String),
    NoProject,
}

struct Setup {
    shelf: Shelf,
    abilities: Vec<Ability>,
    /// What setup offers, on the machine's page once it is read.
    choices: Vec<Choice>,
    /// The page's settings, those of one group after another.
    entries: Vec<Entry>,
    /// The groups of the settings, in order; an entry's section is `FIRST_GROUP` plus its place.
    groups: Vec<String>,
    /// The project's root, which names its files shortly.
    root: Option<String>,
    problems: Vec<String>,
    said: Option<Said>,
    places: Vec<Place>,
}

pub(crate) fn model(cx: &Cx<'_>, shelf: Shelf) -> (Fixed, Box<dyn PageModel>) {
    let abilities = ability::all(cx);
    let choices = match (shelf, cx.offered) {
        (Shelf::Machine, Offered::Read(choices)) => choices.clone(),
        _ => Vec::new(),
    };
    let mut setup = Setup {
        shelf,
        abilities,
        choices,
        entries: Vec::new(),
        groups: Vec::new(),
        root: None,
        problems: Vec::new(),
        said: None,
        places: Vec::new(),
    };
    setup.read(cx.catalogue);
    setup.places = setup.all_places(cx);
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

/// The entries grouped, each group where its first entry stands, and the groups in that order.
fn grouped(entries: Vec<Entry>) -> (Vec<Entry>, Vec<String>) {
    let mut groups: Vec<String> = Vec::new();
    for entry in &entries {
        if !groups.contains(&entry.group) {
            groups.push(entry.group.clone());
        }
    }
    let mut entries = entries;
    entries.sort_by_key(|e| groups.iter().position(|g| *g == e.group));
    (entries, groups)
}

impl Setup {
    /// Takes the page's settings from the catalogue, or says why there are none.
    fn read(&mut self, catalogue: &Catalogued) {
        let catalogue: &Catalogue = match catalogue {
            Catalogued::NotAsked | Catalogued::Reading => return self.said = Some(Said::Reading),
            Catalogued::Failed(why) => return self.said = Some(Said::Failed(why.clone())),
            Catalogued::Read(catalogue) => catalogue,
        };
        self.root.clone_from(&catalogue.root);
        self.problems.clone_from(&catalogue.problems);
        let in_project = matches!(self.shelf, Shelf::Project | Shelf::Local);
        if in_project && catalogue.root.is_none() {
            self.said = Some(Said::NoProject);
            return;
        }
        // A setting that a choice of setup changes is listed once, as the choice.
        let chosen = |e: &Entry| {
            let key = e.setup.as_deref().unwrap_or(&e.key);
            self.choices.iter().any(|c| c.key == key)
        };
        let shelf = self.shelf;
        let entries = catalogue
            .entries
            .iter()
            .filter(|e| shelf.holds(e) && !chosen(e));
        (self.entries, self.groups) = grouped(entries.cloned().collect());
    }

    fn all_places(&self, cx: &Cx<'_>) -> Vec<Place> {
        let mut places = match self.shelf {
            Shelf::Machine => machine_places(cx, &self.abilities, &self.choices),
            _ => Vec::new(),
        };
        places.extend(self.said.is_some().then_some(Place::Said));
        places.extend((0..self.problems.len()).map(Place::Problem));
        places.extend((0..self.entries.len()).map(Place::Entry));
        places
    }

    /// The section a place stands in.
    fn group(&self, place: Place) -> usize {
        match place {
            Place::Ability(_) | Place::Folded => 0,
            Place::Theme | Place::Choice(_) | Place::Offer => 1,
            Place::Said | Place::Problem(_) => 2,
            Place::Entry(at) => {
                let group = &self.entries[at].group;
                FIRST_GROUP + self.groups.iter().position(|g| g == group).unwrap_or(0)
            }
        }
    }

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
            Place::Said => (RowKey("said".into()), self.said_words().1),
            Place::Problem(at) => {
                let text = &self.problems[at];
                (RowKey(format!("problem:{at}")), format!("! {text}"))
            }
            Place::Entry(at) => {
                let entry = &self.entries[at];
                (RowKey::setting(&entry.key), self.find(cx, entry))
            }
        };
        Item {
            key,
            group: self.group(place),
            find: find.to_lowercase(),
            vals: Vec::new(),
        }
    }

    /// What `/` looks in: the key, the group, its values and where they come from.
    fn find(&self, cx: &Cx<'_>, entry: &Entry) -> String {
        let root = self.root.as_deref();
        let mut find = format!("{} {}", entry.key, entry.group);
        for held in &entry.set {
            let value = crate::catalogue::readable(&entry.key, &held.value);
            let from = setting::from(cx, root, held);
            find.push_str(&format!(" {value} {from}"));
        }
        find
    }

    fn place(&self, at: usize) -> Option<Place> {
        self.places.get(at).copied()
    }

    /// The title of the row that says why there are no settings, and its words.
    fn said_words(&self) -> (&'static str, String) {
        match &self.said {
            None => ("", String::new()),
            Some(Said::Reading) => ("The settings", "Reading the settings…".into()),
            Some(Said::Failed(why)) => ("The settings could not be read", why.clone()),
            Some(Said::NoProject) => (
                "No project here",
                "Open fastgate tui inside a project to see its settings.".into(),
            ),
        }
    }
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
            Some(Place::Said) => {
                let (title, why) = self.said_words();
                detail::note(cx, title, &why, room)
            }
            Some(Place::Problem(at)) => {
                let title = "A file of settings could not be read";
                detail::note(cx, title, &self.problems[at], room)
            }
            // A setting's own pop-up draws it, the editor's, so the words live in one place.
            Some(Place::Entry(_)) | None => Detail::default(),
        }
    }

    /// The theme's own row changes it, and a choice opens its options. Every other row opens its
    /// own pop-up, because the list has no detail beside it.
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
            Some(Place::Entry(at)) => explain(&self.entries[at].key),
            Some(Place::Said | Place::Problem(_)) | None => SHOW.into(),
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
            Some(Place::Entry(at)) => explain::entry(cx, self.root.as_deref(), &self.entries[at]),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests;
