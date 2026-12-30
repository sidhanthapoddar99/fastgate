//! Where the person is, as one view tells the next: the fastgate that takes this one's place, or a
//! later view that opens where this one was left. It is text, with one `name=value` in each line.
//! The two may be of different versions and either may be the newer one, so a reader takes the
//! names and values it knows and nothing depends on the rest.

use super::mode::{Mode, Over, Step};
use super::opened::{Opened, Pane, What};
use super::trail::Choice;
use super::{App, Effect, Need};
use crate::model::look::{Colour, Days, Measure, Tab};
use crate::model::scope::Depth;
use crate::model::shape::Shows;
use crate::model::study::Study;
use crate::model::totals::Range;
use crate::pages::quality::Tab as CodeTab;
use crate::pages::{Page, RowKey};
use crate::updates::Upgrade;
use std::collections::BTreeMap;

/// What waits for a document that holds it.
#[derive(Debug, Default)]
pub(super) struct Back {
    /// The version the view ran before.
    before: Option<String>,
    /// The project in view, until a document says whether it is still there.
    project: Option<String>,
    /// The selected row, and how far its detail was scrolled.
    row: Option<(RowKey, usize)>,
    run: Option<OpenRun>,
    /// How many whole documents came since.
    came: u8,
}

/// The opened run, the target it was on, and the first line of its log in view.
#[derive(Debug)]
struct OpenRun {
    id: String,
    target: Option<String>,
    line: Option<usize>,
    alone: bool,
}

/// What none of the first documents holds is gone, and is not waited for any longer.
const DOCUMENTS: u8 = 5;
/// A longer value is left out, because a system limits what a program may be started with.
const LONGEST: usize = 4096;

/// The lines that a later view is not told: what moves while a person reads or arrows through a
/// page, and the version of a restart. So reading writes nothing to the disk.
const MOVING: [&str; 4] = ["row", "read", "line", "before"];

/// The values under names that both sides spell the same, and their one spelling.
const RANGES: [Range; 3] = [Range::Today, Range::Week, Range::Month];
const DAYS: [Days; 4] = [Days::Today, Days::Week, Days::Month, Days::Kept];
const MEASURES: [Measure; 4] = [Measure::Runs, Measure::Tests, Measure::Time, Measure::Cpu];
const COLOURS: [Colour; 3] = [Colour::Starter, Colour::Project, Colour::Result];

fn range(range: Range) -> &'static str {
    Days::of(range).short()
}

/// The one of `all` that is called `said`.
fn known<T: Copy>(all: &[T], name: fn(T) -> &'static str, said: Option<&str>) -> Option<T> {
    all.iter().copied().find(|one| Some(name(*one)) == said)
}

impl App {
    /// Where the person is now.
    pub(super) fn leave_word(&self) -> String {
        let (scope, look) = (&self.scope, self.scope.look);
        let mut said = vec![
            ("page", self.page.handed_name().to_owned()),
            ("days", range(scope.range).to_owned()),
            ("graph-days", look.days.short().to_owned()),
            ("code-days", scope.code_days.short().to_owned()),
            ("code-tab", scope.code_tab.name().to_owned()),
            ("tab", look.tab.handed_name().to_owned()),
            ("measure", look.measure.name().to_owned()),
            ("colour", look.colour.name().to_owned()),
            ("run-shown-as", scope.shape.shows.handed_name().to_owned()),
            ("find", self.state().find.clone()),
        ];
        if let Upgrade::Installed { found, .. } = &self.upgrade {
            said.push(("before", found.have.clone()));
        }
        said.extend(scope.project().map(|id| ("project", id.to_owned())));
        if scope.depth == Depth::All {
            said.push(("projects", "all".to_owned()));
        }
        said.extend(scope.study.handed());
        if scope.narrowed {
            said.push(("narrowed", "shown".to_owned()));
        }
        if scope.temporary {
            said.push(("temporary", "shown".to_owned()));
        }
        if !matches!(
            self.mode,
            Mode::Menu
                | Mode::Explaining {
                    over: Over::Menu,
                    ..
                }
        ) {
            said.push(("in", "page".to_owned()));
        }
        if let Choice::Row { key, .. } = &self.state().choice {
            said.push(("row", key.0.clone()));
            let read = self.state().read.as_ref().filter(|read| read.0 == *key);
            said.extend(read.map(|(_, top)| ("read", top.to_string())));
        }
        said.extend(self.mode.opened().map_or_else(Vec::new, of_run));
        let carries = |value: &str| value.len() <= LONGEST && !value.contains(['\n', '\0']);
        let lines = said.iter().filter(|(_, value)| carries(value));
        lines
            .map(|(name, value)| format!("{name}={value}\n"))
            .collect()
    }

    /// Where a later view opens: [`App::leave_word`] without what is [`MOVING`].
    pub(super) fn resting_place(&self) -> String {
        let said = self.leave_word();
        let rests = |line: &&str| {
            !MOVING
                .iter()
                .any(|name| line.split('=').next() == Some(*name))
        };
        said.split_inclusive('\n').filter(rests).collect()
    }

    /// Asks to keep the place once it changed. `person`: a key or a click came. `waited`: something
    /// was still to be put back before this message. What comes back by itself is kept already, and
    /// a place this version could not read stays for the one that can.
    pub(super) fn keep_place(&mut self, person: bool, waited: bool) -> Option<Effect> {
        let now = self.resting_place();
        let comes_back = !person && (waited || self.back.is_some());
        if comes_back || now == self.kept {
            self.kept = now;
            return None;
        }
        self.kept.clone_from(&now);
        Some(Effect::KeepPlace(now))
    }

    /// The person goes on, so nothing is put back under their hand. A run that was still to be
    /// opened is then no longer where they are, and the place is kept anew.
    pub(super) fn wait_no_longer(&mut self) {
        if self.back.take().is_some_and(|back| back.run.is_some()) {
            self.kept.clear();
        }
    }

    /// Goes where the view before this one was. What needs a document waits for it.
    pub(super) fn come_back(&mut self, said: &str) {
        let given: BTreeMap<&str, &str> = said.lines().filter_map(|l| l.split_once('=')).collect();
        let said = |name: &str| given.get(name).copied();
        let owned = |name: &str| said(name).map(str::to_owned);
        let count = |name: &str| said(name).and_then(|n| n.parse::<usize>().ok());
        let scope = &mut self.scope;
        scope.narrowed = said("narrowed") == Some("shown");
        scope.temporary = said("temporary") == Some("shown");
        scope.range = known(&RANGES, range, said("days")).unwrap_or(scope.range);
        scope.study = Study::of_handed(said);
        scope.code_days = known(&DAYS, Days::short, said("code-days")).unwrap_or(scope.code_days);
        scope.code_tab = known(&CodeTab::ALL, CodeTab::name, said("code-tab")).unwrap_or_default();
        let shape = &mut scope.shape;
        shape.shows =
            known(&Shows::ALL, Shows::handed_name, said("run-shown-as")).unwrap_or(shape.shows);
        let look = &mut scope.look;
        look.days = known(&DAYS, Days::short, said("graph-days")).unwrap_or(look.days);
        look.tab = known(&Tab::ALL, Tab::handed_name, said("tab")).unwrap_or(look.tab);
        look.measure = known(&MEASURES, Measure::name, said("measure")).unwrap_or(look.measure);
        look.colour = known(&COLOURS, Colour::name, said("colour")).unwrap_or(look.colour);
        let mut back = Back {
            before: owned("before"),
            ..Back::default()
        };
        // The rows, the text and the run are of the page.
        if let Some(page) = known(&Page::ALL, Page::handed_name, said("page")) {
            self.page = page;
            self.come_into(owned("project"), said("projects") == Some("all"));
            self.state_mut().find = owned("find").unwrap_or_default();
            if said("in") == Some("page") {
                // A new view is in the menu, from where this step always goes.
                let _ = self.mode.advance(Step::Into);
            }
            let read = count("read").unwrap_or(0);
            back.project = self.scope.project().map(str::to_owned);
            back.row = owned("row").map(|key| (RowKey(key), read));
            back.run = owned("run").map(|id| OpenRun {
                id,
                target: owned("target"),
                line: count("line"),
                alone: said("log") == Some("alone"),
            });
        }
        self.back = Some(back);
        self.need = Need::Person;
    }

    /// A page of projects opens in the one the view was in. Another page shows every project, also
    /// one that an older fastgate narrowed to a project; that one is then the last opened. `all`:
    /// the page added every project up. An export is always read so.
    fn come_into(&mut self, project: Option<String>, all: bool) {
        self.last.clone_from(&project);
        let all = all || self.scope.study.export.is_some();
        let depth = match project {
            Some(id) if self.page.has_projects() => Depth::One(id),
            _ if all && self.page.has_tabs() => Depth::All,
            _ => Depth::Projects,
        };
        self.pages[self.page.place()].open(&depth);
        self.scope.depth = depth;
    }

    /// Puts back what the document in view holds. `whole`: a whole document just came. A key or a
    /// click ends the wait, so nothing moves under a person's hand.
    pub(super) fn put_back(&mut self, whole: bool) -> Vec<Effect> {
        let Some(now) = self.held.as_ref().map(|held| held.doc.fastgate.clone()) else {
            return Vec::new();
        };
        let Some(mut back) = self.back.take() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if let Some(before) = back.before.take_if(|_| whole)
            && before != now
            && self.notice.is_none()
        {
            self.say(&format!("Now fastgate {now}, before {before}"));
        }
        if let Some(project) = back.project.take_if(|_| whole && self.names_projects())
            && !self.names_project(&project)
        {
            // Its records are gone, and its pages would all be empty.
            self.last = None;
            self.start();
            self.follow(self.page, &mut effects);
        }
        if let Some((key, read)) = back.row.take_if(|(key, _)| self.place_of(key).is_some()) {
            let at = self.place_of(&key).unwrap_or(0);
            self.select(at);
            self.state_mut().read = (read > 0).then_some((key, read));
            self.scroll();
        }
        if let Some(run) = back.run.take_if(|run| self.run_of(&run.id).is_some()) {
            effects.extend(self.open_again(&run));
        }
        back.came += u8::from(whole);
        let waits = back.before.is_some()
            || back.project.is_some()
            || back.row.is_some()
            || back.run.is_some();
        self.back = Some(back).filter(|back| waits && back.came < DOCUMENTS);
        effects
    }

    /// The projects that the document in view names, by ID.
    fn projects(&self) -> &[String] {
        let held = self.held.as_ref();
        held.map_or(&[], |held| held.facts.names.projects())
    }

    /// Whether the document can tell a project that is gone: the store was read and names some.
    fn names_projects(&self) -> bool {
        self.commands().is_some() && !self.projects().is_empty()
    }

    fn names_project(&self, id: &str) -> bool {
        self.projects().iter().any(|known| known == id)
    }

    /// Where a row stands among the listed ones.
    fn place_of(&self, key: &RowKey) -> Option<usize> {
        let keys = self.shown.as_ref()?.keys();
        keys.iter().position(|shown| *shown == key)
    }

    fn open_again(&mut self, open: &OpenRun) -> Vec<Effect> {
        let Some(run) = self.run_of(&open.id) else {
            return Vec::new();
        };
        let mut opened = Opened::new(What::Run(Box::new(run)), open.target.as_deref());
        opened.resumes = open.line;
        if open.alone {
            opened.pane = Pane::LogOnly;
        }
        self.open(opened)
    }

    /// The run that the Runs page is still to select or open, so its window is read about it.
    pub(super) fn awaited_run(&self) -> Option<String> {
        let back = self.back.as_ref()?;
        let row = back.row.as_ref();
        let of_row = row.and_then(|(key, _)| key.0.strip_prefix("run:").map(str::to_owned));
        of_row.or_else(|| back.run.as_ref().map(|run| run.id.clone()))
    }
}

/// An opened run. A cause that no listed run stands for has only its row.
fn of_run(opened: &Opened) -> Vec<(&'static str, String)> {
    let What::Run(run) = &opened.what else {
        return Vec::new();
    };
    let mut said = vec![("run", run.id.clone()), ("line", opened.top.to_string())];
    let targets = opened.targets();
    let target = targets.get(opened.target).map(|t| t.name.to_owned());
    said.extend(target.map(|name| ("target", name)));
    if opened.pane == Pane::LogOnly {
        said.push(("log", "alone".to_owned()));
    }
    said
}
