//! The Setup page: what this machine lets fastgate do, and the settings in force in the folder
//! in view, each with the place that set it.

mod ability;
pub(crate) mod advice;
mod detail;
mod explain;
mod look;
mod parts;
mod rows;
pub(super) mod setting;
mod tiles;

use crate::catalogue::{Catalogue, Entry, Held, Layer, Source};
use crate::cx::{Catalogued, Cx, Offered};
use crate::pages::{Copied, Detail, Drawn, Enter, Fixed, PageModel, Room, Section, Tile};
use crate::setup::Choice;
use ability::Ability;
use fastgate_status::Switch;
use parts::{Boxed, files, languages, projects, storage, updates};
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
    /// A number of the machine's storage, by its place among `storage::FACTS`.
    Fact(usize),
    /// A command that shows or clears storage, by its place among `storage::COMMANDS`.
    Command(usize),
    /// That nothing runs elsewhere yet.
    Remote,
    /// That nothing is experimental in this version.
    Quiet,
    /// One of the page's other config files, by its place among them.
    Source(usize),
    /// A look for a newer fastgate. Enter starts it.
    Look,
    /// The install of a newer fastgate. Enter starts it.
    Install,
    /// A project that fastgate keeps something of, by its place among them.
    Project(usize),
    /// The sum of them.
    ProjectSum,
    /// Why there is no project to list.
    NoProjects,
    /// Enter chooses every temporary project.
    ChooseTemporary,
    /// Enter shows what removing the chosen ones takes, and asks.
    RemoveProjects,
}

impl Place {
    /// Whether the row is about the projects.
    fn is_of_projects(self) -> bool {
        matches!(
            self,
            Self::Project(_)
                | Self::ProjectSum
                | Self::NoProjects
                | Self::ChooseTemporary
                | Self::RemoveProjects
        )
    }
}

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
    /// The setting behind each choice, where the catalogue has one, for where it comes from.
    behind: Vec<Option<Entry>>,
    /// The page's settings, in the catalogue's order.
    entries: Vec<Entry>,
    /// The page's other config files.
    sources: Vec<Source>,
    /// How each project is called, on the machine's page.
    projects: Vec<String>,
    /// Every other config file of the project, which names a value it sets.
    others: Vec<String>,
    /// The project's root, which names its files shortly.
    root: Option<String>,
    problems: Vec<String>,
    said: Option<Said>,
    boxes: Vec<Boxed>,
    /// Each row, with the box it stands in.
    places: Vec<(Place, usize)>,
}

pub(crate) fn model(cx: &Cx<'_>, shelf: Shelf) -> (Fixed, Box<dyn PageModel>) {
    let choices = match (shelf, cx.offered) {
        (Shelf::Machine, Offered::Read(choices)) => choices.clone(),
        _ => Vec::new(),
    };
    let mut setup = Setup {
        shelf,
        abilities: ability::all(cx),
        choices,
        behind: Vec::new(),
        entries: Vec::new(),
        sources: Vec::new(),
        projects: match shelf {
            Shelf::Machine => projects::names(cx),
            _ => Vec::new(),
        },
        others: Vec::new(),
        root: None,
        problems: Vec::new(),
        said: None,
        boxes: Vec::new(),
        places: Vec::new(),
    };
    setup.read(cx.catalogue);
    setup.lay_out(cx);
    let fixed = Fixed {
        items: setup.places.iter().map(|p| setup.item(cx, *p)).collect(),
        sorts: &[],
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    (fixed, Box::new(setup))
}

/// The setting a choice of setup changes.
fn behind<'a>(catalogue: &'a Catalogue, choice: &Choice) -> Option<&'a Entry> {
    let key = |e: &&Entry| e.setup.as_deref().unwrap_or(&e.key) == choice.key;
    catalogue.entries.iter().find(key)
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
        let choices = self.choices.iter();
        self.behind = choices.map(|c| behind(catalogue, c).cloned()).collect();
        // A setting that a choice of setup changes is listed once, as the choice.
        let chosen = |e: &Entry| {
            let key = e.setup.as_deref().unwrap_or(&e.key);
            self.choices.iter().any(|c| c.key == key)
        };
        let shelf = self.shelf;
        let entries = catalogue.entries.iter();
        let entries = entries.filter(|e| shelf.holds(e) && !chosen(e));
        self.entries = entries.cloned().collect();
        let layer = shelf.layer();
        let sources = catalogue.sources.iter();
        let own = sources.filter(|s| layer.is_none_or(|l| s.layer == l));
        self.sources = own.cloned().collect();
        self.others = catalogue.sources.iter().map(|s| s.file.clone()).collect();
    }

    /// Where a value comes from, with a file of the project other than a layer's own named by
    /// its path, so a value set there says where to look.
    fn from(&self, cx: &Cx<'_>, held: &Held) -> String {
        let file = crate::catalogue::without_line(&held.file);
        match self.others.iter().any(|other| other == file) {
            true => setting::file(cx, self.root.as_deref(), file),
            false => setting::from(cx, self.root.as_deref(), held),
        }
    }

    fn place(&self, at: usize) -> Option<Place> {
        self.places.get(at).map(|(place, _)| *place)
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

    /// The title of the box above the settings that says what is wrong.
    fn said_title(&self) -> &'static str {
        match (self.said_words().0, self.problems.is_empty()) {
            ("", false) => "Some settings could not be read",
            (title, _) => title,
        }
    }
}

/// The Remote section until something runs elsewhere.
const REMOTE: &str = "Nothing to set yet: fastgate runs every check on this machine.";
/// The Experimental section when it holds nothing.
const QUIET: &str = "Nothing is experimental in this version.";

impl PageModel for Setup {
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        tiles::all(self, cx)
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        rows::sections(self, cx)
    }

    fn heading(&self, at: usize) -> Option<&'static str> {
        match self.place(at)? {
            Place::Entry(at) if updates::is_daily(self.shelf, &self.entries[at]) => {
                Some(updates::HEADING)
            }
            Place::Entry(at) => languages::heading(&self.entries[at].key),
            Place::Look | Place::Install => Some(updates::HEADING),
            _ => None,
        }
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        match self.place(at) {
            None => Vec::new(),
            Some(place) if place.is_of_projects() => projects::cells(self, cx, place, drawn),
            Some(place) => rows::cells(self, cx, place, drawn.widths),
        }
    }

    /// The machine's page always has the theme. The others say where their settings would go.
    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        detail::no_settings(cx, self.shelf)
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let note = |title: &str, text: &str| detail::note(cx, title, text, room);
        match self.place(at) {
            Some(Place::Ability(at)) => detail::ability(cx, &self.abilities[at], room),
            Some(Place::Folded) => detail::folded(cx, &self.abilities, room),
            Some(Place::Theme) => look::detail(cx, room),
            Some(Place::Choice(at)) => look::choice_detail(cx, &self.choices[at], room),
            Some(Place::Offer) => look::offer_detail(cx, room),
            Some(Place::Said) => note(self.said_words().0, &self.said_words().1),
            Some(Place::Problem(at)) => {
                note("A file of settings could not be read", &self.problems[at])
            }
            Some(Place::Fact(at)) => note(storage::FACTS[at], &storage::value(cx, at).to_string()),
            Some(Place::Command(at)) => note(storage::COMMANDS[at].0, storage::COMMANDS[at].1),
            Some(Place::Remote) => note("Remote", REMOTE),
            Some(Place::Quiet) => note("Experimental", QUIET),
            Some(Place::Project(at)) => projects::detail(self, cx, at, room),
            // A setting's and a file's own pop-up draw them, so the words live in one place. The
            // rows of an update open nothing.
            Some(_) | None => Detail::default(),
        }
    }

    /// The theme's own row changes it, a choice opens its options, a command is copied, and the
    /// rows of an update look and install.
    /// Every other row opens its own pop-up, because the list has no detail beside it.
    fn enter(&self, _: &Cx<'_>, at: Option<usize>) -> Enter {
        match at.and_then(|at| self.place(at)) {
            Some(Place::Theme) => Enter::NextTheme,
            Some(Place::Choice(at)) => Enter::Choose(self.choices[at].key.clone()),
            Some(Place::Command(_)) => Enter::Copy,
            Some(Place::Look) => Enter::CheckUpdates,
            Some(Place::Install) => Enter::InstallUpdate,
            Some(Place::ChooseTemporary) => Enter::ChooseTemporary,
            Some(Place::RemoveProjects) => Enter::RemoveProjects,
            Some(Place::ProjectSum | Place::NoProjects) => Enter::Nothing,
            Some(_) => Enter::Setting,
            None => Enter::Nothing,
        }
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        let nothing = |why: &str| Copied::Nothing(why.into());
        let text = match self.place(at) {
            Some(Place::Ability(at)) => match &self.abilities[at] {
                a if a.state == Switch::On => return nothing("It is on already."),
                a if a.waits.is_some() => {
                    return nothing(
                        "Its command has done its part. It works after your next login.",
                    );
                }
                a => match a.repair() {
                    Some(command) => command.clone(),
                    None => return nothing("No command turns it on."),
                },
            },
            Some(Place::Folded) => return nothing("They are on already."),
            Some(Place::Theme) => format!("fastgate tui theme {}", cx.theme.scheme.name()),
            Some(Place::Choice(_) | Place::Offer) => "fastgate setup".into(),
            Some(Place::Entry(at)) => explain(&self.entries[at].key),
            Some(Place::Fact(_)) => storage::COMMANDS[0].0.into(),
            Some(Place::Command(at)) => storage::COMMANDS[at].0.into(),
            Some(Place::Look) => updates::LOOKS.0.into(),
            Some(Place::Install) => updates::INSTALLS.0.into(),
            Some(Place::Source(at)) => self.sources[at].file.clone(),
            Some(place) if place.is_of_projects() => projects::command(cx, place),
            Some(Place::Remote | Place::Quiet) => return nothing("There is nothing to copy."),
            Some(_) | None => SHOW.into(),
        };
        Copied::Text {
            text,
            folder: None,
            note: None,
        }
    }

    fn repair(&self, _: &Cx<'_>, at: usize) -> Option<String> {
        match self.place(at)? {
            Place::Ability(at) => self.abilities[at].repair().cloned(),
            _ => None,
        }
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        match at.and_then(|at| self.place(at)) {
            Some(Place::Ability(at)) => explain::ability(&self.abilities[at]),
            Some(Place::Entry(at)) => explain::entry(cx, self.root.as_deref(), &self.entries[at]),
            Some(Place::Source(at)) => files::explain(self, cx, at),
            Some(Place::Command(at)) => {
                let (command, does) = storage::COMMANDS[at];
                vec![
                    ("Runs".into(), command.into()),
                    ("What it does".into(), does.into()),
                ]
            }
            Some(place @ (Place::Look | Place::Install)) => updates::explain(cx, place),
            Some(place) if place.is_of_projects() => projects::explain(cx, place),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests;
