//! What has the keys: the menu, the page, a text field, the list of projects, an opened run, or
//! the help. The menu and the page take turns: Enter goes into the page, Esc comes back out.
//! No step exists for a document, so a document can neither close nor open anything.

pub(crate) mod edit;

use super::opened::{Opened, Pane};
use super::trail::Picker;

/// A step that the mode does not know. Nothing changed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Illegal;

/// A setting's pop-up, over the page that lists it. The row is the page's selected one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SettingPage {
    /// The row's words alone.
    Words,
    /// A copy of the choice of setup being changed, its pick under the arrows.
    Choice(Box<crate::setup::Choice>),
    /// A setting of the catalogue, being changed for one layer's file or shown only.
    Editor(Box<edit::Editor>),
    /// A config file's text, shown only.
    File(FileBox),
    /// The recommended options that Enter would take, all of them.
    Advice(crate::pages::setup::advice::Preview),
    /// What removing the chosen projects takes, and whether to.
    Removal(RemovalBox),
}

/// The box that asks before projects are removed. It opens on Cancel, and removes just what it
/// showed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RemovalBox {
    /// The projects a person chose, by ID.
    pub(crate) asked: Vec<String>,
    /// `None` until the program answers.
    pub(crate) read: Option<Result<crate::projects::Removal, String>>,
    /// Whether "remove" is picked, not "cancel".
    pub(crate) remove: bool,
    /// The first project in view.
    pub(crate) top: usize,
}

impl RemovalBox {
    /// The projects that would go, once that is known.
    pub(crate) fn goes(&self) -> &[crate::projects::Going] {
        match &self.read {
            Some(Ok(removal)) => &removal.go,
            _ => &[],
        }
    }

    /// Picks "remove" or "cancel". "Remove" can be picked only once it is known what goes.
    pub(crate) fn pick(&mut self, remove: bool) {
        self.remove = remove && !self.goes().is_empty();
    }
}

/// A config file shown as text: what it is, its text once read, and the first line in view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FileBox {
    pub(crate) path: String,
    /// What the file is, such as `boundary`, from the row that opened it.
    pub(crate) role: String,
    /// `None` until the program answers.
    pub(crate) read: Option<Result<String, String>>,
    pub(crate) top: usize,
}

impl FileBox {
    /// The lines of its text; none while it is read or when it could not be.
    pub(crate) fn lines(&self) -> Vec<&str> {
        match &self.read {
            Some(Ok(text)) => text.lines().collect(),
            _ => Vec::new(),
        }
    }

    /// Moves the first line in view by `by`, or to the first or the last, keeping `room` lines
    /// filled where the text is long enough.
    pub(crate) fn scroll(&mut self, by: isize, room: usize) {
        let last = self.lines().len().saturating_sub(room.max(1));
        self.top = self.top.saturating_add_signed(by).min(last);
    }
}

/// The entry that gets ignored once its reason is typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reason {
    pub(crate) project: String,
    pub(crate) key: String,
    pub(crate) text: String,
}

#[derive(Debug)]
pub(crate) enum Mode {
    /// The menu: the arrows go through the pages, and the page shows no selection.
    Menu,
    Page,
    /// The text is kept with its page.
    Finding,
    Picking(Picker),
    /// Why an entry of Improve is ignored, being typed.
    Reasoning(Reason),
    Opened(Box<Opened>),
    FindingInLog(Box<Opened>),
    /// A setting's pop-up over its list.
    Setting(SettingPage),
    Explaining {
        over: Over,
        top: usize,
    },
}

/// What the help lies over, which has the keys again when it closes.
#[derive(Debug)]
pub(crate) enum Over {
    Menu,
    Page,
    Run(Box<Opened>),
}

#[derive(Debug)]
pub(crate) enum Step {
    StartFind,
    EndFind,
    Pick(Picker),
    Reason(Reason),
    Open(Box<Opened>),
    /// The log alone.
    Deeper,
    /// Opens the help, or closes it.
    Explain,
    Close,
    /// To another page.
    Leave,
    /// From the menu into the page.
    Into,
    /// From the page out to the menu.
    Out,
    /// Opens the selected row's pop-up.
    Set(SettingPage),
}

impl Mode {
    /// An illegal step leaves the mode as it was.
    pub(crate) fn advance(&mut self, step: Step) -> Result<(), Illegal> {
        let now = std::mem::replace(self, Self::Page);
        let (next, done) = match (now, step) {
            (Self::Menu, step) => from_menu(step),
            (Self::Page, step) => from_page(step),
            (Self::Finding, Step::EndFind)
            | (Self::Picking(_) | Self::Reasoning(_), Step::Close) => Ok(Self::Page),
            (Self::FindingInLog(run), Step::EndFind) => Ok(Self::Opened(run)),
            (Self::Setting(_), Step::Close | Step::Leave) => Ok(Self::Page),
            (Self::Setting(_), Step::Explain) => Ok(help(Over::Page)),
            (Self::Opened(run), step) => from_opened(run, step),
            (Self::Explaining { over, .. }, step @ (Step::Leave | Step::Close | Step::Explain)) => {
                Ok(match over {
                    Over::Menu => Self::Menu,
                    Over::Run(run) if !matches!(step, Step::Leave) => Self::Opened(run),
                    Over::Page | Over::Run(_) => Self::Page,
                })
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
                over: Over::Run(run),
                ..
            } => Some(run),
            _ => None,
        }
    }

    pub(crate) fn opened_mut(&mut self) -> Option<&mut Opened> {
        match self {
            Self::Opened(run)
            | Self::FindingInLog(run)
            | Self::Explaining {
                over: Over::Run(run),
                ..
            } => Some(run),
            _ => None,
        }
    }
}

/// The help from its first line.
fn help(over: Over) -> Mode {
    Mode::Explaining { over, top: 0 }
}

fn from_menu(step: Step) -> Result<Mode, Mode> {
    match step {
        Step::Into => Ok(Mode::Page),
        Step::Explain => Ok(help(Over::Menu)),
        Step::Leave => Ok(Mode::Menu),
        _ => Err(Mode::Menu),
    }
}

fn from_page(step: Step) -> Result<Mode, Mode> {
    match step {
        Step::StartFind => Ok(Mode::Finding),
        Step::Pick(picker) => Ok(Mode::Picking(picker)),
        Step::Reason(reason) => Ok(Mode::Reasoning(reason)),
        Step::Open(run) => Ok(Mode::Opened(run)),
        Step::Explain => Ok(help(Over::Page)),
        Step::Leave => Ok(Mode::Page),
        Step::Out => Ok(Mode::Menu),
        Step::Set(setting) => Ok(Mode::Setting(setting)),
        _ => Err(Mode::Page),
    }
}

fn from_opened(mut run: Box<Opened>, step: Step) -> Result<Mode, Mode> {
    match (step, run.pane) {
        (Step::StartFind, _) => Ok(Mode::FindingInLog(run)),
        (Step::Explain, _) => Ok(help(Over::Run(run))),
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

    const STEPS: [&str; 12] = [
        "start find",
        "end find",
        "pick",
        "open",
        "deeper",
        "explain",
        "close",
        "leave",
        "into",
        "out",
        "set",
        "reason",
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
            "into" => Step::Into,
            "out" => Step::Out,
            "set" => Step::Set(SettingPage::Words),
            "reason" => Step::Reason(Reason::default()),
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
            "menu" => Mode::Menu,
            "page" => Mode::Page,
            "finding" => Mode::Finding,
            "picking" => Mode::Picking(Picker::default()),
            "reasoning" => Mode::Reasoning(Reason::default()),
            "opened" => Mode::Opened(run(Pane::Whole)),
            "log" => Mode::Opened(run(Pane::LogOnly)),
            "finding in log" => Mode::FindingInLog(run(Pane::Whole)),
            "setting" => Mode::Setting(SettingPage::Words),
            "help" => Mode::Explaining {
                over: Over::Page,
                top: 3,
            },
            "help over menu" => help(Over::Menu),
            _ => help(Over::Run(run(Pane::LogOnly))),
        }
    }

    fn named(mode: &Mode) -> &'static str {
        match mode {
            Mode::Menu => "menu",
            Mode::Page => "page",
            Mode::Finding => "finding",
            Mode::Picking(_) => "picking",
            Mode::Reasoning(_) => "reasoning",
            Mode::Opened(run) if run.pane == Pane::LogOnly => "log",
            Mode::Opened(_) => "opened",
            Mode::FindingInLog(_) => "finding in log",
            Mode::Setting(_) => "setting",
            Mode::Explaining { over, .. } => match over {
                Over::Menu => "help over menu",
                Over::Page => "help",
                Over::Run(_) => "help over log",
            },
        }
    }

    #[test]
    fn every_pair_of_mode_and_step_goes_where_the_table_says() {
        // In the order of STEPS. Empty: the step is refused and nothing changes.
        let table = [
            (
                "menu",
                [
                    "",
                    "",
                    "",
                    "",
                    "",
                    "help over menu",
                    "",
                    "menu",
                    "page",
                    "",
                    "",
                    "",
                ],
            ),
            (
                "page",
                [
                    "finding",
                    "",
                    "picking",
                    "opened",
                    "",
                    "help",
                    "",
                    "page",
                    "",
                    "menu",
                    "setting",
                    "reasoning",
                ],
            ),
            (
                "finding",
                ["", "page", "", "", "", "", "", "", "", "", "", ""],
            ),
            (
                "reasoning",
                ["", "", "", "", "", "", "page", "", "", "", "", ""],
            ),
            (
                "picking",
                ["", "", "", "", "", "", "page", "", "", "", "", ""],
            ),
            (
                "setting",
                ["", "", "", "", "", "help", "page", "page", "", "", "", ""],
            ),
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
                    "",
                    "",
                    "",
                    "",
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
                    "",
                    "",
                    "",
                    "",
                ],
            ),
            (
                "finding in log",
                ["", "opened", "", "", "", "", "", "", "", "", "", ""],
            ),
            (
                "help",
                ["", "", "", "", "", "page", "page", "page", "", "", "", ""],
            ),
            (
                "help over menu",
                ["", "", "", "", "", "menu", "menu", "menu", "", "", "", ""],
            ),
            (
                "help over log",
                ["", "", "", "", "", "log", "log", "page", "", "", "", ""],
            ),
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
