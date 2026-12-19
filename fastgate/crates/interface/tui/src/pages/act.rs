//! What a page answers to Enter and to `c`. The app does it.

use super::{Page, RowKey};
use crate::cx::{Cx, Width};
use crate::model::runs::run_rerun;
use crate::theme::Role;
use crate::widgets::{COPIES, ends, label};
use fastgate_status::{CommandRun, FailureCause};
use ratatui::text::{Line, Span};
use std::path::PathBuf;

/// What Enter does. The footer's word comes from the variant and the page it goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Enter {
    Nothing,
    /// "open". By its ID, at the first target that failed.
    Run(String),
    /// "open log". The newest run that met it when the document still has it, else its log alone.
    Cause {
        project: String,
        key: String,
    },
    /// "its runs" or "its times".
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
    /// "look now": for a newer fastgate.
    CheckUpdates,
    /// "install" the newer fastgate, or "why not" where there is none to install.
    InstallUpdate,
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
const NARROWED: &str = "How it was narrowed, such as with --all, is not kept.";

impl Copied {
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

    /// The command, or why there is none, and the key that copies it.
    pub(crate) fn line(&self, cx: &Cx<'_>, name: (&str, u16), width: u16) -> Line<'static> {
        let t = cx.theme;
        let (text, hint) = match self {
            Self::Nothing(why) => (t.span(Role::Dim, why.clone()), String::new()),
            Self::Text { text, folder, .. } => {
                let copies = match cx.width {
                    Width::Compact => "c copies",
                    _ => COPIES,
                };
                let gone = folder.is_none().then_some("worktree gone, ");
                let hint = format!("{}{copies}", gone.unwrap_or_default());
                (Span::styled(text.clone(), t.bold()), hint)
            }
        };
        let hint = Line::from(t.span(Role::Dim, hint));
        ends(label(t, name.0, name.1, vec![text]), hint, width)
    }

    /// As [`Self::line`] where the whole command fits. A longer one wraps at its words under
    /// its name, because a cut command cannot be copied by reading it.
    pub(crate) fn lines(&self, cx: &Cx<'_>, name: (&str, u16), width: u16) -> Vec<Line<'static>> {
        let line = self.line(cx, name, width);
        let Self::Text { text, folder, .. } = self else {
            return vec![line];
        };
        let whole = crate::widgets::plain(&line.spans).contains(text.as_str());
        if whole && line.width() <= usize::from(width) {
            return vec![line];
        }
        let t = cx.theme;
        let short = cx.width == Width::Compact;
        let mut lines = crate::widgets::commands(t, name, text.clone(), width, short);
        if folder.is_none() {
            lines.push(label(
                t,
                "",
                name.1,
                vec![t.span(Role::Dim, "worktree gone")],
            ));
        }
        lines
    }
}
