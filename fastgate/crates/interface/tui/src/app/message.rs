//! What the view is told, and what it asks of the program.

use super::log::Log;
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
    /// What a setting does.
    About {
        key: String,
        read: Result<String, String>,
    },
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
    /// Where the person was in the view that started this one in its stead.
    CameBack(String),
    /// How far the export got, or the zip it wrote.
    Export(crate::export::ExportMove),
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

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    ReadLog {
        ticket: u64,
        path: PathBuf,
    },
    About(String),
    /// To the terminal's clipboard.
    Copy(String),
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
    /// About a newer fastgate, maybe over the network.
    Updates(Errand),
    /// The text of one config file.
    ReadConfigFile(String),
    /// One zip of the logs, records and settings, in Downloads.
    Export,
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
    /// The lists of known vulnerabilities, over the network.
    ReadLists,
    Refresh,
    /// The case lists are read only while a page shows them.
    ReadCases(bool),
    ReadActivity(bool),
    /// The newest runs of the project the view shows, or of every project.
    ReadRunsOf(Option<String>),
    /// The window of the list of runs the Runs page shows, or `None` when it does not show.
    ReadRunsWindow(Option<fastgate_status::RunsAsk>),
    Quit,
    /// The other fastgate in this program's place takes the terminal, in this process's stead, and
    /// hears where the person is.
    Restart(String),
    /// The shell gets the terminal until it lets the view go on.
    Stop,
}

impl Effect {
    /// Whether it saves something the person chose. Its answer is a [`Msg::saved`].
    pub(crate) fn saves(&self) -> bool {
        matches!(
            self,
            Self::SaveTheme(_)
                | Self::SaveSetup { .. }
                | Self::SaveSetting { .. }
                | Self::TakeAdvice(_)
                | Self::Mark { .. }
        )
    }
}

impl Msg {
    /// Whether it answers an [`Effect::saves`].
    pub(crate) fn saved(&self) -> bool {
        matches!(
            self,
            Self::ThemeSaved(_)
                | Self::SetupSaved { .. }
                | Self::SettingSaved { .. }
                | Self::AdviceTaken { .. }
                | Self::Marked { .. }
        )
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
