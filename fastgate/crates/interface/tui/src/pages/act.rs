//! What a page answers to Enter and to `c`. The app does it.

use super::{Detail, Page, Room, RowKey};
use crate::cx::Cx;
use crate::model::runs::run_rerun;
use crate::widgets::details::{self, Button, Shown};
use fastgate_status::{CommandRun, FailureCause};
use ratatui::text::Line;
use std::path::PathBuf;

/// What Enter does. The footer's word comes from the variant and the page it goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Enter {
    Nothing,
    /// "open": this project, on the same page.
    Project(String),
    /// "open": every project as one, on the same page.
    AllProjects,
    /// "open". By its ID, at the first target that failed.
    Run(String),
    /// "open log". The newest run that met it when the document still has it, else its log alone.
    Cause {
        project: String,
        key: String,
    },
    /// "its runs", "its times" or "its findings".
    Go {
        page: Page,
        project: Option<String>,
        find: String,
        row: Option<RowKey>,
    },
    /// "runs of shop": every run of the project. `why` says what the person asked for and will not
    /// find there.
    Runs {
        project: String,
        why: Option<String>,
    },
    /// "change theme".
    NextTheme,
    /// "open": the selected row's pop-up, with its words.
    Setting,
    /// "change": the pop-up of the choice of setup with this key, with its options.
    Choose(String),
    /// "copy": the row's command, as `c` copies it.
    Copy,
    /// "show them": what Improve leaves out of its list, or "hide them".
    LeftOut,
    /// "look now": for a newer fastgate.
    CheckUpdates,
    /// "install" the newer fastgate, or "why not" where there is none to install.
    InstallUpdate,
    /// "choose", or "choose none": every temporary project that can go.
    ChooseTemporary,
    /// "show what goes": the box that asks before the chosen projects are removed.
    RemoveProjects,
    /// "export": one zip of the logs, records and settings.
    Export,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Copied {
    /// `folder`: the worktree it must run in. The shell adds the `cd` when that is not this folder.
    Text {
        text: String,
        folder: Option<PathBuf>,
        note: Option<String>,
    },
    Nothing(String),
}

const GONE: &str = "Its worktree is gone, so run it in another one.";
/// Under a command whose worktree is gone: it runs from this folder after the copy.
const GONE_SHORT: &str = "Its worktree is gone.";
const NARROWED: &str = "How it was narrowed, such as with --all, is not kept.";

impl Copied {
    /// A text that runs nowhere, such as a path or an ID.
    pub(crate) fn whole(text: String) -> Self {
        Self::Text {
            text,
            folder: None,
            note: None,
        }
    }

    /// The run again, or `own`, the command of one of its failures, in the worktree it ran in.
    pub(crate) fn run(run: &CommandRun, own: Option<String>) -> Self {
        // What a kept command line would say and this one cannot.
        let narrowed = own.is_none() && run.command == "gate" && run.args.is_none();
        let notes = [
            run.worktree_gone.then_some(GONE),
            narrowed.then_some(NARROWED),
        ];
        let notes: Vec<&str> = notes.into_iter().flatten().collect();
        match own.map_or_else(|| run_rerun(run), Ok) {
            Ok(text) => Self::Text {
                text,
                // A folder that is gone cannot be gone to.
                folder: (!run.worktree_gone).then(|| PathBuf::from(&run.worktree)),
                note: (!notes.is_empty()).then(|| notes.join(" ")),
            },
            Err(why) => Self::Nothing(why),
        }
    }

    /// The cause again, in a worktree that still has it, because another one gives another answer.
    pub(crate) fn cause(cause: &FailureCause) -> Self {
        let place = cause.places.iter().find(|p| !p.gone);
        match &cause.rerun {
            Some(text) => Self::Text {
                text: text.clone(),
                folder: place.map(|p| PathBuf::from(&p.worktree)),
                note: place.is_none().then(|| GONE.to_owned()),
            },
            None => Self::Nothing("This cause kept no command.".into()),
        }
    }

    /// The command in a box of its own, titled `name`, with its copy button on the box's edge; or
    /// why there is none.
    pub(crate) fn boxed(&self, cx: &Cx<'_>, name: &str, width: u16) -> Detail {
        let right = match self {
            Self::Text { .. } => Line::from(Button::Copy.spans(cx.theme, true)),
            Self::Nothing(_) => Line::default(),
        };
        Detail {
            title: Line::raw(name.to_owned()),
            right,
            lines: self.shown().lines(cx.theme, width),
            ..Detail::default()
        }
    }

    /// The command under a heading with its copy button, in lines of its own, or why there is
    /// none. A long command wraps at its words, because a cut one cannot be read. In a short box
    /// of `room` it stands on one line where the whole command fits.
    pub(crate) fn block_in(&self, cx: &Cx<'_>, name: &str, room: Room) -> Vec<Line<'static>> {
        let rows = if room.scrolls() { u16::MAX } else { room.rows };
        details::command_in(cx.theme, name, self.shown(), (room.width, rows))
    }

    fn shown(&self) -> Shown<'_> {
        match self {
            Self::Nothing(why) => Shown::Nothing(why),
            Self::Text { text, folder, .. } => Shown::Command {
                text,
                note: folder.is_none().then_some(GONE_SHORT),
            },
        }
    }
}
