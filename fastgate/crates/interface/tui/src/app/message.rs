//! What the view is told, and what it asks of the program.

use super::log::Log;
use crate::analysis;
use crate::theme::Scheme;
use crate::updates::{Errand, UpgradeMove};
use fastgate_status::Status;
use ratatui::crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use std::path::PathBuf;

/// The wall clock, and one that only goes on.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Clock {
    pub(crate) wall_ms: u64,
    pub(crate) steady_ms: u64,
}

pub(crate) enum Msg {
    Key(KeyEvent),
    /// A click or a turn of the wheel; the reader passes on no other.
    Mouse(MouseEvent),
    Resized(u16, u16),
    Tick(Clock),
    /// The screen shows everything and no message waits.
    Idle,
    /// `first`: the one of a start that still waits for the machine and the queue.
    Document {
        doc: Box<Status>,
        first: bool,
    },
    Log {
        ticket: u64,
        read: Result<Log, String>,
    },
    /// The answer to a [`Work::saves`].
    Saved(Box<Msg>),
    ThemeSaved(Result<String, String>),
    /// What came of setting a suggestion's status: its short id, or why it was not set.
    Marked {
        status: String,
        saved: Result<String, String>,
    },
    /// Why the lists of known vulnerabilities are not being read again.
    ListsNotAsked(String),
    /// What setup offers on this machine.
    Offered(Result<Vec<crate::setup::Choice>, String>),
    /// The agents fastgate's skill can be added to.
    Integrations(Vec<crate::catalogue::Integration>),
    /// Every setting, with its value in each layer.
    Catalogue(Result<crate::catalogue::Catalogue, String>),
    /// What the program answered about a newer fastgate.
    Updates(UpgradeMove),
    /// The fastgate in this program's place could not start in its stead, and why.
    NotRestarted(String),
    /// A command that had the terminal ended, or why it did not do its part.
    RanHere {
        command: String,
        ended: Result<(), String>,
    },
    /// Where the person was in the view before: the one that started this one in its stead, or the
    /// last one that kept its place.
    CameBack(String),
    /// How far the export got, or the zip it wrote.
    Export(crate::export::ExportMove),
    /// The projects of this machine, or what a removal of some takes or took.
    Projects(crate::projects::Answer),
    /// What `fastgate analyze` or `fastgate improve` says to what a page asked.
    Analysed {
        ask: analysis::Ask,
        read: Result<analysis::Answer, String>,
    },
    /// The text of one config file.
    ConfigFile {
        path: String,
        read: Result<String, String>,
    },
    /// One setting was changed in one layer's file.
    SettingSaved {
        layer: crate::catalogue::Layer,
        key: String,
        saved: Result<crate::catalogue::Saved, String>,
    },
    /// The recommended options of these keys were taken: the file written, `None` when nothing
    /// changed.
    AdviceTaken {
        keys: Vec<String>,
        saved: Result<Option<String>, String>,
    },
    /// One setup choice was saved at option `picked`, in these files.
    SetupSaved {
        key: String,
        picked: usize,
        saved: Result<Vec<String>, String>,
    },
}

/// Whose newest runs a document lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RunsOf {
    /// The project the view shows, or every project.
    pub(crate) project: Option<String>,
    /// The projects it hides, whose runs take no place in the list.
    pub(crate) without: Vec<String>,
}

/// What the thread that reads the documents is asked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Refresh,
    /// The case lists are read only while a page shows them.
    Cases(bool),
    Activity(bool),
    RunsOf(RunsOf),
    /// The window of the list of runs the Runs page shows, or `None` when it does not show.
    RunsWindow(Option<fastgate_status::RunsAsk>),
}

/// A small job for the program, done one after another.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Work {
    SaveTheme(Scheme),
    /// What setup offers on this machine.
    ReadSetup,
    /// One setup choice at option `picked`.
    SaveSetup {
        key: String,
        picked: usize,
    },
    /// The recommended options of these keys of the machine's file, in one write.
    TakeAdvice(Vec<String>),
    /// Every setting, with its value in each layer.
    ReadSettings,
    /// The agents fastgate's skill can be added to.
    ReadIntegrations,
    /// The lists of known vulnerabilities, over the network.
    ReadLists,
    /// The text of one config file.
    ReadConfigFile(String),
    /// One setting in one layer's file.
    SaveSetting {
        layer: crate::catalogue::Layer,
        key: String,
        change: crate::catalogue::Change,
    },
    /// One tracked suggestion of a project, by its key, to a status a person chose.
    Mark {
        project: String,
        key: String,
        status: String,
    },
}

impl Work {
    /// Whether it saves something the person chose, which the end of the view waits for. Its
    /// answer then comes as [`Msg::Saved`].
    pub(crate) fn saves(&self) -> bool {
        match self {
            Self::SaveTheme(_)
            | Self::SaveSetup { .. }
            | Self::TakeAdvice(_)
            | Self::SaveSetting { .. }
            | Self::Mark { .. } => true,
            Self::ReadSetup
            | Self::ReadSettings
            | Self::ReadIntegrations
            | Self::ReadLists
            | Self::ReadConfigFile(_) => false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    Ask(Ask),
    Work(Work),
    ReadLog {
        ticket: u64,
        path: PathBuf,
    },
    /// To the terminal's clipboard.
    Copy(String),
    /// About a newer fastgate, maybe over the network.
    Updates(Errand),
    /// One zip of the logs, records and settings, in Downloads.
    Export,
    /// About the projects of this machine: their list, or the removal of some.
    Projects(crate::projects::Errand),
    /// What a page about many runs asks. Only the one asked last is answered.
    Analyse(analysis::Ask),
    Quit,
    /// The other fastgate in this program's place takes the terminal, in this process's stead, and
    /// hears where the person is.
    Restart(String),
    /// A command that the view shows takes the terminal until it ends.
    RunHere(String),
    /// Where the person is now, for a later view to open there. It is kept at each change and
    /// not at the end, because a terminal that closes gives the view no time for it.
    KeepPlace(String),
    /// The shell gets the terminal until it lets the view go on.
    Stop,
}

impl Effect {
    pub(crate) fn saves(&self) -> bool {
        matches!(self, Self::Work(work) if work.saves())
    }
}

/// One or a few lines above the keys, until the next key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Notice {
    Said(String),
    Failed(String),
    /// What the part under the mouse says in words, until the mouse leaves it.
    Hover(String),
    Sent {
        text: String,
        note: Option<String>,
    },
}

/// The mouse moved, with no button and no wheel.
pub(crate) fn is_move_event(event: MouseEvent) -> bool {
    event.kind == MouseEventKind::Moved
}

pub(crate) fn is_move(msg: &Msg) -> bool {
    matches!(msg, Msg::Mouse(event) if is_move_event(*event))
}
