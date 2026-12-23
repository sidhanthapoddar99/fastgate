//! The projects that fastgate keeps something of, as Global lists them: what the program tells of
//! each, which ones a person chose, and what a removal would take or took. The program reads and
//! removes them, with the same code as its command, so the two never differ.

use std::collections::{BTreeMap, BTreeSet};

/// What fastgate keeps of one project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Project {
    /// Its ID.
    pub project: String,
    /// The checkout of its newest run, when one is known.
    pub folder: Option<String>,
    pub runs: u64,
    pub last_run_ms: Option<i64>,
    /// Why it cannot be removed now.
    pub active: Option<String>,
    /// Every folder of it is one for temporary files.
    pub temporary: bool,
    /// No folder of it is there any more.
    pub gone: bool,
    /// A removal of it was stopped before its end.
    pub half_removed: bool,
    /// What it takes in fastgate's home, once measured.
    pub bytes: Option<u64>,
}

/// One project that a removal takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Going {
    pub project: String,
    pub runs: u64,
    /// When its newest run started. A removal leaves a project that ran again since a preview.
    pub last_run_ms: Option<i64>,
    /// The rows of the history that are its own.
    pub rows: u64,
    pub bytes: Option<u64>,
    /// `false` in a preview, and where it could not be removed.
    pub removed: bool,
}

/// One project that stays, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stays {
    pub project: String,
    pub why: String,
}

/// What a removal would take, or took.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removal {
    pub go: Vec<Going>,
    pub stay: Vec<Stays>,
    /// What went wrong, each in one sentence.
    pub faults: Vec<String>,
}

/// What the program is asked to do, on a thread of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Errand {
    /// The list at once, then again with what each project takes.
    Read,
    /// What a removal of these would take.
    Preview(Vec<String>),
    /// These, as a preview showed them.
    Remove(Vec<Going>),
}

pub(crate) enum Answer {
    /// `last`: no other list follows this one.
    List {
        read: Result<Vec<Project>, String>,
        last: bool,
    },
    Preview {
        asked: Vec<String>,
        read: Result<Removal, String>,
    },
    Removed(Result<Removal, String>),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum List {
    #[default]
    NotRead,
    Failed(String),
    Read(Vec<Project>),
}

/// What Global knows of the projects, and what the person chose.
#[derive(Debug, Default)]
pub(crate) struct Projects {
    pub(crate) list: List,
    /// A list is on its way.
    pub(crate) reading: bool,
    /// The list on its way began before a removal ended, so it is not taken and another is read.
    pub(crate) outdated: bool,
    /// When the last one came, by the steady clock.
    pub(crate) read_ms: u64,
    /// The chosen ones, by ID. Each is in the list and can go.
    pub(crate) chosen: BTreeSet<String>,
    /// How many are being removed now.
    pub(crate) removing: Option<usize>,
    /// Why some stayed at the last removal.
    pub(crate) stayed: BTreeMap<String, String>,
}

impl Projects {
    pub(crate) fn all(&self) -> &[Project] {
        match &self.list {
            List::Read(all) => all,
            _ => &[],
        }
    }

    pub(crate) fn chosen(&self) -> impl Iterator<Item = &Project> {
        let all = self.all().iter();
        all.filter(|one| self.chosen.contains(&one.project))
    }

    /// The temporary ones that can go now.
    pub(crate) fn temporary(&self) -> impl Iterator<Item = &Project> {
        let all = self.all().iter();
        all.filter(|one| one.temporary && one.active.is_none())
    }

    /// Takes a new list. What is not measured yet keeps the size it had, and what is gone or
    /// active by now is chosen no more.
    pub(crate) fn take(&mut self, mut all: Vec<Project>) {
        for one in all.iter_mut().filter(|one| one.bytes.is_none()) {
            let before = self.all().iter().find(|it| it.project == one.project);
            one.bytes = before.and_then(|before| before.bytes);
        }
        let can_go = |id: &String| {
            let one = all.iter().find(|one| one.project == *id);
            one.is_some_and(|one| one.active.is_none())
        };
        self.chosen.retain(can_go);
        self.stayed.retain(|id, _| can_go(id));
        self.list = List::Read(all);
    }

    /// Those that a removal took are in the list no more.
    pub(crate) fn removed(&mut self, removal: &Removal) {
        let gone: BTreeSet<&str> = removal.went().map(|one| one.project.as_str()).collect();
        if let List::Read(all) = &mut self.list {
            all.retain(|one| !gone.contains(one.project.as_str()));
        }
        let stays = removal.stay.iter();
        self.stayed = stays.map(|s| (s.project.clone(), s.why.clone())).collect();
        let stayed = &self.stayed;
        self.chosen
            .retain(|id| !gone.contains(id.as_str()) && !stayed.contains_key(id));
    }
}

impl Removal {
    pub(crate) fn went(&self) -> impl Iterator<Item = &Going> {
        self.go.iter().filter(|one| one.removed)
    }
}

/// The sum of the sizes, `None` where one is not known.
pub(crate) fn bytes(mut all: impl Iterator<Item = Option<u64>>) -> Option<u64> {
    all.try_fold(0u64, |sum, bytes| Some(sum.saturating_add(bytes?)))
}

/// `3 projects`.
pub(crate) fn count(projects: usize) -> String {
    crate::fmt::count(projects as u64, "project", "projects")
}

/// `212 MB`, or that it is not known.
pub(crate) fn size(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| crate::fmt::UNKNOWN.to_owned(), crate::fmt::disk)
}
