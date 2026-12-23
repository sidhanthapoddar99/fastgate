//! Where each row stands on a settings page: the section a key's top table belongs to, and the
//! boxes in the order each page shows them.

pub(super) mod files;
mod items;
pub(super) mod languages;
pub(super) mod projects;
pub(super) mod storage;
pub(super) mod updates;

use super::{Place, Setup, Shelf, setting};
use crate::catalogue::Entry;
use crate::cx::Cx;
use fastgate_status::Switch;

/// A section of the settings pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    General,
    Test,
    Resources,
    Storage,
    /// Nothing to set yet; the machine's page says so.
    Remote,
    Experimental,
    /// One box, with a heading for each language.
    Languages,
    /// A box for each boundary.
    Boundaries,
    /// A box for each target.
    Targets,
    Rules,
    /// The project's other config files, each opening as text.
    Files,
}

/// Each top table of the config, and its section. A table this list does not name stands in
/// General, so a new one is shown rather than lost.
const TABLES: &[(&str, Part)] = &[
    ("general", Part::General),
    ("config-dir", Part::General),
    ("external", Part::General),
    ("theme", Part::General),
    ("test", Part::Test),
    ("lint", Part::Test),
    ("format", Part::Test),
    ("typecheck", Part::Test),
    ("warnings", Part::Test),
    ("database", Part::Test),
    ("reserve", Part::Resources),
    ("ram", Part::Resources),
    ("retention", Part::Storage),
    ("cache", Part::Storage),
    ("db", Part::Storage),
    ("log", Part::Storage),
    ("share", Part::Storage),
    ("beta", Part::Experimental),
    ("rust", Part::Languages),
    ("typescript", Part::Languages),
    ("python", Part::Languages),
    ("go", Part::Languages),
    ("boundary", Part::Boundaries),
    ("boundaries", Part::Boundaries),
    ("target", Part::Targets),
    ("rule", Part::Rules),
    ("group", Part::Rules),
    ("step", Part::Rules),
    ("skip", Part::Rules),
    ("ignore", Part::Rules),
    ("include", Part::Rules),
    ("selection", Part::Rules),
];

/// The machine's page: what a person sets once for every project first.
const MACHINE: &[Part] = &[
    Part::General,
    Part::Test,
    Part::Resources,
    Part::Storage,
    Part::Remote,
    Part::Experimental,
    Part::Languages,
    Part::Boundaries,
    Part::Targets,
    Part::Rules,
    Part::Files,
];

/// The project's pages and In force: the project's own shape first.
const PROJECT: &[Part] = &[
    Part::General,
    Part::Boundaries,
    Part::Targets,
    Part::Rules,
    Part::Test,
    Part::Languages,
    Part::Resources,
    Part::Storage,
    Part::Experimental,
    Part::Files,
];

impl Part {
    /// The section of a dotted key, by its top table.
    pub(super) fn of(key: &str) -> Self {
        let top = key.split('.').next().unwrap_or(key);
        let found = TABLES.iter().find(|(table, _)| *table == top);
        found.map_or(Self::General, |(_, part)| *part)
    }

    /// The sections in the order the page shows them. Every section that holds keys is in each.
    pub(super) fn order(shelf: Shelf) -> &'static [Self] {
        match shelf {
            Shelf::Machine => MACHINE,
            Shelf::Project | Shelf::Local | Shelf::All => PROJECT,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Test => "Test",
            Self::Resources => "Resources",
            Self::Storage => "Storage",
            Self::Remote => "Remote",
            Self::Experimental => "Experimental",
            Self::Languages => "Languages",
            Self::Boundaries => "Boundaries",
            Self::Targets => "Targets",
            Self::Rules => "Rules",
            Self::Files => "Files",
        }
    }

    /// Whether each group of the section has a box of its own: a boundary, a target.
    fn split(self) -> bool {
        matches!(self, Self::Boundaries | Self::Targets)
    }

    /// The table whose keys the section's one box names without it: `budget` for `test.budget`.
    fn home(self) -> Option<&'static str> {
        TABLES
            .iter()
            .find(|(_, part)| *part == self)
            .map(|(table, _)| *table)
    }
}

/// A setting's name in its box: without the table the box, or the heading in it, already names.
pub(super) fn name(entry: &Entry) -> &str {
    let part = Part::of(&entry.key);
    if part.split() {
        return setting::short(entry);
    }
    if part == Part::Languages {
        return languages::name(&entry.key);
    }
    let home = part.home().unwrap_or_default();
    let rest = entry
        .key
        .strip_prefix(home)
        .and_then(|r| r.strip_prefix('.'));
    rest.filter(|r| !r.is_empty()).unwrap_or(&entry.key)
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
            self.after(cx, *part, &settings, &mut laid);
        }
        (self.boxes, self.places) = (laid.boxes, laid.places);
    }

    /// What follows a section's settings on its page: the machine's abilities after its
    /// resources, its disk and its projects after storage, the word that nothing is remote or experimental yet,
    /// and the files.
    fn after(&self, cx: &Cx<'_>, part: Part, settings: &[Settings], laid: &mut Laid) {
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
            Part::Remote if machine => laid.put("Remote", Look::Note, [Place::Remote]),
            Part::Experimental if machine && !settings.iter().any(|s| s.0 == part) => {
                laid.put("Experimental", Look::Note, [Place::Quiet]);
            }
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
        let mut put = |key: &str, group: &str, place: Place| {
            let part = Part::of(key);
            let group = part.split().then(|| group.to_owned());
            match boxes.iter_mut().find(|(p, g, _)| *p == part && *g == group) {
                Some((_, _, places)) => places.push(place),
                None => boxes.push((part, group, vec![place])),
            }
        };
        // Until setup's choices are read, the theme's own row stands in for them.
        if self.shelf == Shelf::Machine && self.choices.is_empty() {
            put("general", "", Place::Theme);
            put("general", "", Place::Offer);
        }
        for (at, choice) in self.choices.iter().enumerate() {
            let top = choice.key.split('.').next().unwrap_or_default();
            put(&choice.key, top, Place::Choice(at));
        }
        for (at, entry) in self.entries.iter().enumerate() {
            put(&entry.key, &entry.group, Place::Entry(at));
        }
        if self.shelf == Shelf::Machine {
            put("general", "", Place::Look);
            put("general", "", Place::Install);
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
                    Place::Entry(at) => languages::rank(&self.entries[*at].key),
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
    use super::{MACHINE, PROJECT, Part, TABLES};

    #[test]
    fn every_section_that_holds_keys_is_on_every_page() {
        for (table, part) in TABLES {
            assert!(MACHINE.contains(part), "{table} on Global");
            assert!(PROJECT.contains(part), "{table} on the project's pages");
        }
    }

    #[test]
    fn a_key_stands_in_its_top_table_s_section_and_an_unknown_one_in_general() {
        assert_eq!(Part::of("test.budget"), Part::Test);
        assert_eq!(Part::of("lint"), Part::Test);
        assert_eq!(Part::of("retention.old-builds-keep"), Part::Storage);
        assert_eq!(Part::of("rust.features"), Part::Languages);
        assert_eq!(Part::of("boundary.core.paths"), Part::Boundaries);
        assert_eq!(Part::of("brand-new.key"), Part::General);
    }
}
