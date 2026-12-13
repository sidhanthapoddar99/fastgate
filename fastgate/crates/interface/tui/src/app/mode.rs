//! What has the keys: the page, a text field, the list of projects, an opened run, or the help.
//! No step exists for a document, so a document can neither close nor open anything.

use super::opened::{Opened, Pane};
use super::trail::Picker;

/// A step that the mode does not know. Nothing changed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Illegal;

#[derive(Debug)]
pub(crate) enum Mode {
    Page,
    /// The text is kept with its page.
    Finding,
    Picking(Picker),
    Opened(Box<Opened>),
    FindingInLog(Box<Opened>),
    Explaining {
        /// The run that the help lies over, else it is the page.
        under: Option<Box<Opened>>,
        top: usize,
    },
}

#[derive(Debug)]
pub(crate) enum Step {
    StartFind,
    EndFind,
    Pick(Picker),
    Open(Box<Opened>),
    /// The log alone.
    Deeper,
    /// Opens the help, or closes it.
    Explain,
    Close,
    /// To another page.
    Leave,
}

impl Mode {
    /// An illegal step leaves the mode as it was.
    pub(crate) fn advance(&mut self, step: Step) -> Result<(), Illegal> {
        let now = std::mem::replace(self, Self::Page);
        let (next, done) = match (now, step) {
            (Self::Page, step) => from_page(step),
            (Self::Finding, Step::EndFind) | (Self::Picking(_), Step::Close) => Ok(Self::Page),
            (Self::FindingInLog(run), Step::EndFind) => Ok(Self::Opened(run)),
            (Self::Opened(run), step) => from_opened(run, step),
            (Self::Explaining { .. }, Step::Leave) => Ok(Self::Page),
            (Self::Explaining { under, .. }, Step::Close | Step::Explain) => {
                Ok(under.map_or(Self::Page, Self::Opened))
            }
            (now, _) => Err(now),
        }
        .map_or_else(|now| (now, Err(Illegal)), |next| (next, Ok(())));
        *self = next;
        done
    }

    pub(crate) fn opened(&self) -> Option<&Opened> {
        match self {
            Self::Opened(run)
            | Self::FindingInLog(run)
            | Self::Explaining {
                under: Some(run), ..
            } => Some(run),
            _ => None,
        }
    }

    pub(crate) fn opened_mut(&mut self) -> Option<&mut Opened> {
        match self {
            Self::Opened(run)
            | Self::FindingInLog(run)
            | Self::Explaining {
                under: Some(run), ..
            } => Some(run),
            _ => None,
        }
    }
}

fn from_page(step: Step) -> Result<Mode, Mode> {
    match step {
        Step::StartFind => Ok(Mode::Finding),
        Step::Pick(picker) => Ok(Mode::Picking(picker)),
        Step::Open(run) => Ok(Mode::Opened(run)),
        Step::Explain => Ok(Mode::Explaining {
            under: None,
            top: 0,
        }),
        Step::Leave => Ok(Mode::Page),
        _ => Err(Mode::Page),
    }
}

fn from_opened(mut run: Box<Opened>, step: Step) -> Result<Mode, Mode> {
    match (step, run.pane) {
        (Step::StartFind, _) => Ok(Mode::FindingInLog(run)),
        (Step::Explain, _) => Ok(Mode::Explaining {
            under: Some(run),
            top: 0,
        }),
        (Step::Leave, _) | (Step::Close, Pane::Whole) => Ok(Mode::Page),
        (Step::Deeper, Pane::Whole) => {
            run.pane = Pane::LogOnly;
            Ok(Mode::Opened(run))
        }
        (Step::Close, Pane::LogOnly) => {
            run.pane = Pane::Whole;
            Ok(Mode::Opened(run))
        }
        _ => Err(Mode::Opened(run)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::opened_run;

    const STEPS: [&str; 8] = [
        "start find",
        "end find",
        "pick",
        "open",
        "deeper",
        "explain",
        "close",
        "leave",
    ];

    fn step(name: &str) -> Step {
        match name {
            "start find" => Step::StartFind,
            "end find" => Step::EndFind,
            "pick" => Step::Pick(Picker::default()),
            "open" => Step::Open(Box::new(opened_run())),
            "deeper" => Step::Deeper,
            "explain" => Step::Explain,
            "close" => Step::Close,
            _ => Step::Leave,
        }
    }

    fn mode(name: &str) -> Mode {
        let run = |pane| {
            let mut run = Box::new(opened_run());
            run.pane = pane;
            run
        };
        match name {
            "page" => Mode::Page,
            "finding" => Mode::Finding,
            "picking" => Mode::Picking(Picker::default()),
            "opened" => Mode::Opened(run(Pane::Whole)),
            "log" => Mode::Opened(run(Pane::LogOnly)),
            "finding in log" => Mode::FindingInLog(run(Pane::Whole)),
            "help" => Mode::Explaining {
                under: None,
                top: 3,
            },
            _ => Mode::Explaining {
                under: Some(run(Pane::LogOnly)),
                top: 0,
            },
        }
    }

    fn named(mode: &Mode) -> &'static str {
        match mode {
            Mode::Page => "page",
            Mode::Finding => "finding",
            Mode::Picking(_) => "picking",
            Mode::Opened(run) if run.pane == Pane::LogOnly => "log",
            Mode::Opened(_) => "opened",
            Mode::FindingInLog(_) => "finding in log",
            Mode::Explaining { under: None, .. } => "help",
            Mode::Explaining { .. } => "help over log",
        }
    }

    #[test]
    fn every_pair_of_mode_and_step_goes_where_the_table_says() {
        // In the order of STEPS. Empty: the step is refused and nothing changes.
        let table = [
            (
                "page",
                ["finding", "", "picking", "opened", "", "help", "", "page"],
            ),
            ("finding", ["", "page", "", "", "", "", "", ""]),
            ("picking", ["", "", "", "", "", "", "page", ""]),
            (
                "opened",
                [
                    "finding in log",
                    "",
                    "",
                    "",
                    "log",
                    "help over log",
                    "page",
                    "page",
                ],
            ),
            (
                "log",
                [
                    "finding in log",
                    "",
                    "",
                    "",
                    "",
                    "help over log",
                    "opened",
                    "page",
                ],
            ),
            ("finding in log", ["", "opened", "", "", "", "", "", ""]),
            ("help", ["", "", "", "", "", "page", "page", "page"]),
            ("help over log", ["", "", "", "", "", "log", "log", "page"]),
        ];
        for (from, wants) in table {
            for (name, want) in STEPS.into_iter().zip(wants) {
                let mut mode = mode(from);
                let done = mode.advance(step(name));
                assert_eq!(done.is_ok(), !want.is_empty(), "{from}, {name}");
                let want = if want.is_empty() { from } else { want };
                assert_eq!(named(&mode), want, "{from}, {name}");
            }
        }
    }
}
