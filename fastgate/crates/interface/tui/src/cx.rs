//! What a page may read: the document, what was worked out from it once, and the choices of the
//! person in front of it. A page never reads a clock, a file or the terminal.

use crate::model::aside::{Aside, Left};
use crate::model::causes;
use crate::model::names::Names;
use crate::model::time::Time;
use crate::model::totals::Scope;
use crate::theme::Theme;
use crate::widgets::panel::SIDES;
use fastgate_status::{
    Builds, CaseLists, CommandRun, Commands, ConfigView, Disks, Machine, Part, ProjectInsights,
    QueueView, Share, Shared, Status, Vulnerabilities,
};
use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;

/// What `fastgate setup` offers on this machine, as the program read it for the view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Offered {
    #[default]
    NotAsked,
    Reading,
    Read(Vec<crate::setup::Choice>),
    Failed(String),
}

/// Every setting, as the program read it for the settings pages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Catalogued {
    #[default]
    NotAsked,
    Reading,
    Read(crate::catalogue::Catalogue),
    Failed(String),
}

/// The coding agents fastgate's skill can be added to, as the program read them for Integrations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Agents {
    #[default]
    NotAsked,
    Reading,
    Read(Vec<crate::catalogue::Integration>),
}

/// How much room a box of the list has inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Width {
    /// Under 86 cells: a window of 80, or a list beside its detail.
    Compact,
    /// 86 to 125: a window of 120.
    Full,
    /// From 126: a window of 160 and more.
    Wide,
}

impl Cx<'_> {
    /// The list stands beside the detail with room for few columns: the names, the result's
    /// sign and a time. What it leaves out, the detail says.
    pub(crate) fn narrow(&self) -> bool {
        self.list < 64
    }

    /// The cells inside each of `count` key numbers side by side, a cell apart.
    pub(crate) fn tile_room(&self, count: u16) -> usize {
        let count = count.max(1);
        usize::from((self.tiles_row().saturating_sub(count - 1) / count).saturating_sub(SIDES))
    }

    /// The `Tile` width of each of `count` tiles that share the row alike.
    pub(crate) fn even_tile(&self, count: u16) -> u16 {
        u16::try_from(self.tile_room(count)).unwrap_or(u16::MAX) + 2
    }

    /// Whether the row holds tiles of these widths, each told in two cells less, as `Tile`
    /// widths are, and drawn with its inner space, a cell between two.
    pub(crate) fn tiles_hold(&self, widths: &[u16]) -> bool {
        let count = u16::try_from(widths.len()).unwrap_or(u16::MAX);
        let words: u16 = widths.iter().sum();
        words + count * (SIDES - 2) + count.saturating_sub(1) <= self.tiles_row()
    }

    /// `Tile` widths for tiles with these titles where the row does not hold their own: each
    /// first takes its title whole, then the rest goes to the narrowest, so their words share
    /// what is left alike. Where even the titles do not fit, an even share.
    pub(crate) fn tile_rooms(&self, titles: &[&str]) -> Vec<u16> {
        let count = u16::try_from(titles.len()).unwrap_or(u16::MAX).max(1);
        let row = self.tiles_row().saturating_sub(count - 1);
        let mut drawn: Vec<u16> = titles
            .iter()
            .map(|t| {
                u16::try_from(crate::fmt::cells(t) + 1)
                    .unwrap_or(u16::MAX)
                    .saturating_add(SIDES)
            })
            .collect();
        let least: u16 = drawn.iter().fold(0, |a, w| a.saturating_add(*w));
        if least > row {
            return vec![self.even_tile(count); titles.len()];
        }
        for _ in 0..row - least {
            if let Some(narrowest) = drawn.iter_mut().min() {
                *narrowest += 1;
            }
        }
        drawn.iter().map(|w| w - SIDES + 2).collect()
    }

    /// The row of tiles spans the page's box, its edges and the inner space included.
    fn tiles_row(&self) -> u16 {
        self.wide + 4
    }
}

impl Width {
    pub(crate) fn of(cells: u16) -> Self {
        match cells {
            0..86 => Self::Compact,
            86..126 => Self::Full,
            _ => Self::Wide,
        }
    }
}

pub(crate) struct Cx<'a> {
    pub(crate) doc: &'a Status,
    pub(crate) facts: &'a Facts,
    pub(crate) scope: &'a Scope,
    /// The wall clock, or the last document's time while no new one comes, so a late page does
    /// not count on by itself.
    pub(crate) now_ms: u64,
    pub(crate) theme: &'a Theme,
    /// What setup offers, for the Setup page.
    pub(crate) offered: &'a Offered,
    /// Every setting, for the settings pages.
    pub(crate) catalogue: &'a Catalogued,
    /// The agents the skill can be added to, for Integrations.
    pub(crate) agents: &'a Agents,
    /// The projects of this machine, for Global.
    pub(crate) projects: &'a crate::projects::Projects,
    /// What was said of many runs, for Analytics and Improve.
    pub(crate) analyses: &'a crate::analysis::Analyses,
    /// Where the export stands, for Export.
    pub(crate) export: &'a crate::export::Export,
    /// How far the view is with a newer fastgate.
    pub(crate) upgrade: &'a crate::updates::Upgrade,
    /// The class of the list's boxes.
    pub(crate) width: Width,
    /// The cells inside a box of the list.
    pub(crate) list: u16,
    /// The class of a box that spans the page.
    pub(crate) page: Width,
    /// The cells inside a box that spans the page.
    pub(crate) wide: u16,
    /// The window of the list of runs the view last asked for, if any.
    pub(crate) runs_asked: Option<&'a fastgate_status::RunsAsk>,
}

/// Worked out once per document.
pub(crate) struct Facts {
    /// The Errors badge for each project filter the menu has shown.
    failing: RefCell<BTreeMap<Option<String>, usize>>,
    /// The places of the listed runs by what they did, for whoever looks for runs like one.
    pub(crate) by_work: OnceCell<Vec<usize>>,
    pub(crate) names: Names,
    pub(crate) time: Time,
    /// The project of the folder in view.
    pub(crate) here: Option<String>,
    /// The rows the toggles took out of the document: those of narrowed runs, and those of projects
    /// in temporary folders.
    pub(crate) aside: Aside,
}

impl Facts {
    /// `home`: the person's home folder, which paths show as `~`.
    pub(crate) fn of(doc: &Status, home: Option<&str>) -> Self {
        let names = Names::of(doc, home);
        Self {
            failing: RefCell::default(),
            by_work: OnceCell::new(),
            here: names.here(&doc.folder),
            time: Time::of(doc),
            names,
            aside: Aside::default(),
        }
    }

    /// Takes out of `doc` what `left` names, once what was taken before is back. `false`: just that
    /// is out already.
    pub(crate) fn leave_out(&mut self, doc: &mut Status, left: Left) -> bool {
        if self.aside.is_for(&left) {
            return false;
        }
        self.bring_back(doc);
        self.aside = Aside::take(doc, left);
        // What was worked out from the rows of before.
        (self.failing, self.by_work) = (RefCell::default(), OnceCell::new());
        true
    }

    /// Puts every row that was taken out of `doc` back in its place.
    pub(crate) fn bring_back(&mut self, doc: &mut Status) {
        std::mem::take(&mut self.aside).give(doc);
    }
}

/// Why a part is not there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gap {
    /// The next document has it.
    Reading,
    /// There is nothing to read yet.
    Nothing(String),
    Unknown(String),
}

impl Gap {
    pub(crate) fn why(&self) -> &str {
        match self {
            Self::Reading => "it is being read",
            Self::Nothing(why) | Self::Unknown(why) => why,
        }
    }
}

fn part<T>(part: &Part<T>) -> Result<&T, Gap> {
    match part {
        Part::Read(value) => Ok(value),
        _ if part.is_coming() => Err(Gap::Reading),
        Part::None { why } => Err(Gap::Nothing(why.clone())),
        Part::Unknown { why } => Err(Gap::Unknown(why.clone())),
    }
}

fn shared<T>(found: &Part<Shared<T>>) -> Result<&T, Gap> {
    part(found).map(|read| &**read)
}

/// The names of the disks that one of the document's folders is on.
pub(crate) fn disks_of<'a>(d: &'a Disks, folder: &str) -> Result<&'a [String], Gap> {
    let found = d.folders.iter().find(|f| f.what == folder);
    let none = || Gap::Nothing("the disk behind this folder is not in the document".into());
    Ok(&part(&found.ok_or_else(none)?.on)?.disks)
}

impl<'a> Cx<'a> {
    pub(crate) fn machine(&self) -> Result<&'a Machine, Gap> {
        part(&self.doc.machine)
    }

    pub(crate) fn queue(&self) -> Result<&'a QueueView, Gap> {
        part(&self.doc.queue)
    }

    pub(crate) fn share(&self) -> Result<&'a Share, Gap> {
        part(&self.doc.share)
    }

    /// The sums behind Activity, read only while it shows.
    pub(crate) fn activity(&self) -> Result<&'a fastgate_status::Activity, Gap> {
        shared(&self.doc.activity)
    }

    pub(crate) fn commands(&self) -> Result<&'a Commands, Gap> {
        shared(&self.doc.commands)
    }

    /// Group causes only when the menu needs their count. Failures still open count in
    /// every time range, so only the project filter matters within one document.
    pub(crate) fn failing(&self) -> Result<usize, Gap> {
        let commands = self.commands()?;
        let mut counts = self.facts.failing.borrow_mut();
        if let Some(&count) = counts.get(&self.scope.project) {
            return Ok(count);
        }
        let mine = commands.causes.iter().filter(|c| self.shows(&c.project));
        let count = causes::failing(&causes::cause_rows(mine));
        counts.insert(self.scope.project.clone(), count);
        Ok(count)
    }

    /// Whether the listed runs are those of the project the view shows. Just after another
    /// project is picked they are still the last one's, until the reader lists the new one's.
    pub(crate) fn runs_listed_here(&self) -> bool {
        self.commands()
            .is_ok_and(|c| c.listed.project == self.scope.project)
    }

    /// The listed runs, newest first. None while they are not read.
    pub(crate) fn runs(&self) -> &'a [CommandRun] {
        self.commands().map_or(&[], |c| &c.runs)
    }

    /// What everything writes each second to the disks that hold fastgate's home. `None` from a
    /// single reading.
    pub(crate) fn disk_rate(&self) -> Result<Option<u64>, Gap> {
        let disks = self.disks()?;
        let home = disks_of(disks, "home").unwrap_or_default();
        let rates = disks.disks.iter().filter(|d| home.contains(&d.name));
        let rates: Vec<Option<u64>> = rates.map(|d| d.write_rate).collect();
        if rates.is_empty() {
            return Err(Gap::Unknown(
                "which disk fastgate's home is on could not be read".into(),
            ));
        }
        Ok(rates.into_iter().sum::<Option<u64>>())
    }

    pub(crate) fn disks(&self) -> Result<&'a Disks, Gap> {
        part(&self.doc.disks)
    }

    pub(crate) fn storage(&self) -> Option<&'a fastgate_status::Storage> {
        self.builds().ok()?.storage.as_ref()?.read()
    }

    pub(crate) fn builds(&self) -> Result<&'a Builds, Gap> {
        shared(&part(&self.doc.analytics)?.builds)
    }

    /// Read only while Speed is open, so it is [`Gap::Reading`] for a moment there.
    pub(crate) fn cases(&self) -> Result<&'a CaseLists, Gap> {
        shared(&part(&self.doc.timings)?.cases)
    }

    pub(crate) fn insights(&self) -> Result<&'a ProjectInsights, Gap> {
        shared(&self.doc.insights)
    }

    pub(crate) fn vulnerabilities(&self) -> Result<&'a Vulnerabilities, Gap> {
        shared(&self.doc.vulnerabilities)
    }

    pub(crate) fn config(&self) -> Result<&'a ConfigView, Gap> {
        part(&self.doc.config)
    }

    /// Whether the project filter lets this project through.
    pub(crate) fn shows(&self, project: &str) -> bool {
        self.scope.project.as_deref().is_none_or(|p| p == project)
    }

    /// How many projects in temporary folders the toggle hides, or would hide while it shows them.
    pub(crate) fn temporary(&self) -> usize {
        let (here, only) = (self.facts.here.as_ref(), self.scope.project.as_ref());
        let known = crate::model::temporary(self.doc).iter();
        known
            .filter(|id| here != Some(id) && only != Some(id))
            .count()
    }

    /// Whether the project filter and the narrowed toggle let this run through.
    pub(crate) fn shows_run(&self, run: &CommandRun) -> bool {
        self.shows(&run.project) && (self.scope.narrowed || !crate::model::runs::narrowed(run))
    }
}
