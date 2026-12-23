//! Where the person is, as one fastgate tells the next that takes its place. It is text, with one
//! `name=value` in each line. The two are of different versions and either may be the newer one,
//! so a reader takes the names and values it knows and nothing depends on the rest.

use super::mode::{Mode, Over, Step};
use super::opened::{Opened, Pane, What};
use super::trail::Choice;
use super::{App, Effect, Need};
use crate::model::look::{Colour, Days, Measure, Tab};
use crate::model::totals::Range;
use crate::pages::{Page, RowKey};
use crate::updates::Upgrade;
use std::collections::BTreeMap;

/// What waits for a document that holds it.
#[derive(Debug, Default)]
pub(super) struct Back {
    /// The version the view ran before.
    before: Option<String>,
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
            ("tab", look.tab.handed_name().to_owned()),
            ("measure", look.measure.name().to_owned()),
            ("colour", look.colour.name().to_owned()),
            ("find", self.state().find.clone()),
        ];
        if let Upgrade::Installed { found, .. } = &self.upgrade {
            said.push(("before", found.have.clone()));
        }
        said.extend(scope.project.clone().map(|id| ("project", id)));
        if scope.narrowed {
            said.push(("narrowed", "shown".to_owned()));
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

    /// Goes where the view before this one was. What needs a document waits for it.
    pub(super) fn come_back(&mut self, said: &str) {
        let given: BTreeMap<&str, &str> = said.lines().filter_map(|l| l.split_once('=')).collect();
        let said = |name: &str| given.get(name).copied();
        let owned = |name: &str| said(name).map(str::to_owned);
        let count = |name: &str| said(name).and_then(|n| n.parse::<usize>().ok());
        let scope = &mut self.scope;
        scope.project = owned("project");
        scope.narrowed = said("narrowed") == Some("shown");
        scope.range = known(&RANGES, range, said("days")).unwrap_or(scope.range);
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
            self.state_mut().find = owned("find").unwrap_or_default();
            if said("in") == Some("page") {
                // A new view is in the menu, from where this step always goes.
                let _ = self.mode.advance(Step::Into);
            }
            let read = count("read").unwrap_or(0);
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

    /// Puts back what the document in view holds. `whole`: a whole document just came. A key or a
    /// click ends the wait, so nothing moves under a person's hand.
    pub(super) fn put_back(&mut self, whole: bool) -> Vec<Effect> {
        let Some(now) = self.held.as_ref().map(|held| held.doc.fastgate.clone()) else {
            return Vec::new();
        };
        let Some(mut back) = self.back.take() else {
            return Vec::new();
        };
        if let Some(before) = back.before.take_if(|_| whole)
            && before != now
            && self.notice.is_none()
        {
            self.say(&format!("Now fastgate {now}, before {before}"));
        }
        if let Some((key, read)) = back.row.take_if(|(key, _)| self.place_of(key).is_some()) {
            let at = self.place_of(&key).unwrap_or(0);
            self.select(at);
            self.state_mut().read = (read > 0).then_some((key, read));
            self.scroll();
        }
        let mut effects = Vec::new();
        if let Some(run) = back.run.take_if(|run| self.run_of(&run.id).is_some()) {
            effects = self.open_again(&run);
        }
        back.came += u8::from(whole);
        let waits = back.before.is_some() || back.row.is_some() || back.run.is_some();
        self.back = Some(back).filter(|back| waits && back.came < DOCUMENTS);
        effects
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
