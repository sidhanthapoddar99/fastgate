//! Where each row stands on a settings page: the section its group belongs to, and the boxes in the
//! order each page shows them.

pub(super) mod files;
mod items;
pub(super) mod languages;
pub(super) mod projects;
pub(super) mod storage;
pub(super) mod updates;

use super::{Place, Setup, Shelf};
use crate::catalogue::Entry;
use crate::cx::Cx;
use fastgate_status::Switch;

/// A section of the settings pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    General,
    Checks,
    Resources,
    Storage,
    /// Nothing to set yet; the machine's page says so.
    Remote,
    Experimental,
    /// One box, with a heading for each language.
    Languages,
    /// A box for each boundary.
    Boundaries,
    /// A box for each recipe.
    Recipes,
    /// A box for each resource that the project starts for its tests.
    Started,
    /// The project's other config files, each opening as text.
    Files,
}

/// The first word of a setting's group, and its section: a table of the main file, or what the
/// file is that holds the setting. One that this list does not name stands in General, so a new
/// one is shown rather than lost.
const GROUPS: &[(&str, Part)] = &[
    ("checks", Part::Checks),
    ("vulnerabilities", Part::Checks),
    ("rules", Part::Checks),
    ("gate", Part::Checks),
    ("merge", Part::Checks),
    ("reserve", Part::Resources),
    ("ram", Part::Resources),
    ("resources", Part::Resources),
    ("retention", Part::Storage),
    ("log", Part::Storage),
    (languages::GROUP, Part::Languages),
    ("boundary", Part::Boundaries),
    ("recipe", Part::Recipes),
    ("resource", Part::Started),
];

/// The machine's page: what a person sets once for every project first.
const MACHINE: &[Part] = &[
    Part::General,
    Part::Checks,
    Part::Resources,
    Part::Storage,
    Part::Remote,
    Part::Experimental,
    Part::Languages,
    Part::Files,
];

/// The project's pages and In force: the project's own shape first.
const PROJECT: &[Part] = &[
    Part::General,
    Part::Boundaries,
    Part::Recipes,
    Part::Started,
    Part::Checks,
    Part::Languages,
    Part::Resources,
    Part::Storage,
    Part::Files,
];

impl Part {
    /// The section of a group, by its first word.
    pub(super) fn of(group: &str) -> Self {
        let first = group.split(' ').next().unwrap_or(group);
        let found = GROUPS.iter().find(|(word, _)| *word == first);
        found.map_or(Self::General, |(_, part)| *part)
    }

    /// The sections in the order the page shows them.
    pub(super) fn order(shelf: Shelf) -> &'static [Self] {
        match shelf {
            Shelf::Machine => MACHINE,
            Shelf::Project | Shelf::Local | Shelf::All => PROJECT,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Checks => "Checks",
            Self::Resources => "Resources",
            Self::Storage => "Storage",
            Self::Remote => "Remote",
            Self::Experimental => "Experimental",
            Self::Languages => "Languages",
            Self::Boundaries => "Boundaries",
            Self::Recipes => "Recipes",
            Self::Started => "Started for tests",
            Self::Files => "Files",
        }
    }

    /// Whether each group of the section has a box of its own: a boundary, a recipe.
    fn split(self) -> bool {
        matches!(self, Self::Boundaries | Self::Recipes | Self::Started)
    }

    /// The group whose settings the section's one box names without it: `limit` for
    /// `checks.limit`.
    fn home(self) -> Option<&'static str> {
        let mut groups = GROUPS.iter();
        let found = groups.find(|(_, part)| *part == self);
        found.map(|(word, _)| *word)
    }
}

/// A setting's name in its box: without the table the box, or the heading in it, already names.
pub(super) fn name(entry: &Entry) -> &str {
    let part = Part::of(&entry.group);
    let home = part.home() == Some(entry.group.as_str());
    match part.split() || part == Part::Languages || home {
        true => &entry.name,
        false => &entry.key,
    }
}

/// What a box holds, which decides its columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    Abilities,
    /// Choices and settings, in the columns every such box of the page shares.
    Settings,
    /// One line of words.
    Note,
    /// The machine's storage and the commands that clear it.
    Disk,
    /// The projects, of which some can be removed.
    Projects,
    /// What chooses and removes them.
    Clean,
    Files,
}

pub(super) struct Boxed {
    pub(super) title: String,
    pub(super) look: Look,
}

/// A box of settings: its section, the group it alone holds where the section splits, its rows.
type Settings = (Part, Option<String>, Vec<Place>);

#[derive(Default)]
struct Laid {
    boxes: Vec<Boxed>,
    places: Vec<(Place, usize)>,
}

impl Laid {
    /// A box with these rows, unless it has none.
    fn put(
        &mut self,
        title: impl Into<String>,
        look: Look,
        places: impl IntoIterator<Item = Place>,
    ) {
        let at = self.boxes.len();
        let before = self.places.len();
        self.places
            .extend(places.into_iter().map(|place| (place, at)));
        if self.places.len() > before {
            let title = title.into();
            self.boxes.push(Boxed { title, look });
        }
    }
}

impl Setup {
    /// The boxes in the page's order, and each row with the box it stands in.
    pub(super) fn lay_out(&mut self, cx: &Cx<'_>) {
        let mut laid = Laid::default();
        let said = (self.said.is_some()).then_some(Place::Said);
        let problems = (0..self.problems.len()).map(Place::Problem);
        laid.put(
            self.said_title(),
            Look::Note,
            said.into_iter().chain(problems),
        );
        let settings = self.settings_boxes();
        for part in Part::order(self.shelf) {
            for (_, group, places) in settings.iter().filter(|(p, ..)| p == part) {
                let title = match group {
                    Some(group) => crate::say::first_up(group),
                    None => part.name().to_owned(),
                };
                laid.put(title, Look::Settings, places.iter().copied());
            }
            self.after(cx, *part, &mut laid);
        }
        (self.boxes, self.places) = (laid.boxes, laid.places);
    }

    /// What follows a section's settings on its page: the machine's abilities after its
    /// resources, its disk and its projects after storage, the word that nothing is remote or experimental yet,
    /// and the files.
    fn after(&self, cx: &Cx<'_>, part: Part, laid: &mut Laid) {
        let machine = self.shelf == Shelf::Machine;
        match part {
            Part::Resources if machine => {
                laid.put("Abilities", Look::Abilities, self.ability_places(cx));
            }
            Part::Storage if machine => {
                let title = "Storage · on disk, and what clears it";
                laid.put(title, Look::Disk, storage::places());
                laid.put(projects::TITLE, Look::Projects, projects::places(cx));
                laid.put(projects::CLEAN, Look::Clean, projects::clean(cx));
            }
            Part::Remote => laid.put(part.name(), Look::Note, [Place::Remote]),
            Part::Experimental => laid.put(part.name(), Look::Note, [Place::Quiet]),
            Part::Files => {
                let title = "Files · Enter shows one's text";
                laid.put(
                    title,
                    Look::Files,
                    (0..self.sources.len()).map(Place::Source),
                );
            }
            _ => {}
        }
    }

    /// The boxes of choices and settings, each section's in the order their first row stands.
    fn settings_boxes(&self) -> Vec<Settings> {
        let mut boxes: Vec<Settings> = Vec::new();
        let mut put = |group: &str, place: Place| {
            let part = Part::of(group);
            let group = part.split().then(|| group.to_owned());
            match boxes.iter_mut().find(|(p, g, _)| *p == part && *g == group) {
                Some((_, _, places)) => places.push(place),
                None => boxes.push((part, group, vec![place])),
            }
        };
        // Until setup's choices are read, the theme's own row stands in for them.
        if self.shelf == Shelf::Machine && self.choices.is_empty() {
            put("", Place::Theme);
            put("", Place::Offer);
        }
        for (at, choice) in self.choices.iter().enumerate() {
            let top = choice.key.split('.').next().unwrap_or_default();
            put(top, Place::Choice(at));
        }
        for (at, entry) in self.entries.iter().enumerate() {
            put(&entry.group, Place::Entry(at));
        }
        if self.shelf == Shelf::Machine {
            put("", Place::Look);
            put("", Place::Install);
        }
        self.under_headings(&mut boxes);
        boxes
    }

    /// Brings the rows of each heading together, in the headings' order.
    fn under_headings(&self, boxes: &mut [Settings]) {
        for (part, _, places) in boxes {
            match part {
                Part::General => places.sort_by_key(|place| updates::rank(self, *place)),
                Part::Languages => places.sort_by_key(|place| match place {
                    Place::Entry(at) => languages::rank(&self.entries[*at]),
                    _ => (0, 0),
                }),
                _ => {}
            }
        }
    }

    /// The abilities, with those that are on folded into one row where a small screen would
    /// not hold them.
    fn ability_places(&self, cx: &Cx<'_>) -> Vec<Place> {
        let on = self
            .abilities
            .iter()
            .filter(|a| a.state == Switch::On)
            .count();
        let fold = cx.page == crate::cx::Width::Compact && on > 1;
        let shown = if fold {
            self.abilities.len() - on
        } else {
            self.abilities.len()
        };
        let mut places: Vec<Place> = (0..shown).map(Place::Ability).collect();
        places.extend(fold.then_some(Place::Folded));
        places
    }
}

#[cfg(test)]
mod tests {
    use super::{GROUPS, PROJECT, Part};

    #[test]
    fn every_section_that_holds_settings_is_on_the_project_s_pages() {
        for (group, part) in GROUPS {
            assert!(PROJECT.contains(part), "{group}");
        }
    }

    #[test]
    fn a_setting_stands_in_the_section_of_its_group_and_an_unknown_one_in_general() {
        for (group, part) in [
            ("checks", Part::Checks),
            ("retention", Part::Storage),
            ("language rust", Part::Languages),
            ("boundary checks", Part::Boundaries),
            ("resource main", Part::Started),
            ("resources", Part::Resources),
            ("top level", Part::General),
            ("brand-new", Part::General),
        ] {
            assert_eq!(Part::of(group), part, "{group}");
        }
    }
}
