//! What a page may read: the document, what was worked out from it once, and the choices of the
//! person in front of it. A page never reads a clock, a file or the terminal.

use crate::model::names::Names;
use crate::model::time::Time;
use crate::model::totals::Scope;
use crate::theme::Theme;
use fastgate_status::{
    Builds, CaseLists, CommandRun, Commands, ConfigView, Disks, Machine, Part, ProjectInsights,
    QueueView, Share, Status,
};
use std::collections::BTreeMap;

/// How much room the page's table has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Width {
    /// Under 120 columns.
    Compact,
    /// 120 to 159, and the list of a screen of 200 or more.
    Full,
    /// 160 to 199.
    Wide,
}

impl Width {
    pub(crate) fn of(columns: u16) -> Self {
        match columns {
            0..120 => Self::Compact,
            160..200 => Self::Wide,
            _ => Self::Full,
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
    pub(crate) width: Width,
}

/// Worked out once per document.
pub(crate) struct Facts {
    pub(crate) names: Names,
    pub(crate) time: Time,
    /// The project of the folder in view.
    pub(crate) here: Option<String>,
    /// What a config key does, for the keys already asked.
    pub(crate) abouts: BTreeMap<String, Result<String, String>>,
}

impl Facts {
    /// `home`: the person's home folder, which paths show as `~`.
    pub(crate) fn of(
        doc: &Status,
        abouts: BTreeMap<String, Result<String, String>>,
        home: Option<&str>,
    ) -> Self {
        let names = Names::of(doc, home);
        Self {
            here: names.here(&doc.folder),
            time: Time::of(doc),
            names,
            abouts,
        }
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

const OLDER: &str = "this document comes from an older fastgate, which did not read it";

fn part<T>(part: &Part<T>) -> Result<&T, Gap> {
    match part {
        Part::Read(value) => Ok(value),
        _ if part.is_coming() => Err(Gap::Reading),
        Part::None { why } => Err(Gap::Nothing(why.clone())),
        Part::Unknown { why } => Err(Gap::Unknown(why.clone())),
    }
}

fn maybe<T>(found: Option<&Part<T>>) -> Result<&T, Gap> {
    found.map_or_else(|| Err(Gap::Unknown(OLDER.into())), part)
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

    pub(crate) fn commands(&self) -> Result<&'a Commands, Gap> {
        maybe(self.doc.commands.as_ref())
    }

    /// The listed runs, newest first. None while they are not read.
    pub(crate) fn runs(&self) -> &'a [CommandRun] {
        self.commands().map_or(&[], |c| &c.runs)
    }

    pub(crate) fn disks(&self) -> Result<&'a Disks, Gap> {
        maybe(self.doc.disks.as_ref())
    }

    pub(crate) fn builds(&self) -> Result<&'a Builds, Gap> {
        part(&part(&self.doc.analytics)?.builds)
    }

    /// Read only while Speed is open, so it is [`Gap::Reading`] for a moment there.
    pub(crate) fn cases(&self) -> Result<&'a CaseLists, Gap> {
        part(&part(&self.doc.timings)?.cases)
    }

    pub(crate) fn insights(&self) -> Result<&'a ProjectInsights, Gap> {
        maybe(self.doc.insights.as_ref())
    }

    pub(crate) fn config(&self) -> Result<&'a ConfigView, Gap> {
        part(&self.doc.config)
    }

    /// Whether the project filter lets this project through.
    pub(crate) fn shows(&self, project: &str) -> bool {
        self.scope.project.as_deref().is_none_or(|p| p == project)
    }
}
