//! The five parts of a run, the same everywhere: a fill, words and, in each theme, a colour. What
//! is neither a wait, a build nor a test is `Others` in a table and has one colour, so the four
//! colours of a bar are the four columns of a table.

use fastgate_status::CommandParts;

/// A part of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Waited,
    Ready,
    Built,
    Tested,
    Finished,
}

impl Phase {
    pub(crate) const ALL: [Phase; 5] = [
        Phase::Waited,
        Phase::Ready,
        Phase::Built,
        Phase::Tested,
        Phase::Finished,
    ];

    /// How long it took of a run.
    pub(crate) fn of(self, parts: &CommandParts) -> u64 {
        match self {
            Self::Waited => parts.waited_ms,
            Self::Ready => parts.ready_ms,
            Self::Built => parts.built_ms,
            Self::Tested => parts.tested_ms,
            Self::Finished => parts.finished_ms,
        }
    }

    /// Its fill, which tells it apart without colour.
    pub(crate) fn glyph(self) -> &'static str {
        ["·", "░", "▓", "█", "▒"][self.place()]
    }

    pub(crate) fn words(self) -> &'static str {
        [
            "waited in line",
            "got ready",
            "built",
            "tested",
            "finished up",
        ][self.place()]
    }

    /// The same in one word.
    pub(crate) fn word(self) -> &'static str {
        ["waited", "ready", "built", "tested", "finished"][self.place()]
    }

    /// The column it counts under in a table, which is also its colour.
    pub(crate) fn activity(self) -> Activity {
        match self {
            Self::Waited => Activity::Wait,
            Self::Built => Activity::Build,
            Self::Tested => Activity::Test,
            Self::Ready | Self::Finished => Activity::Others,
        }
    }

    fn place(self) -> usize {
        match self {
            Self::Waited => 0,
            Self::Ready => 1,
            Self::Built => 2,
            Self::Tested => 3,
            Self::Finished => 4,
        }
    }
}

/// What time went into, as the columns of a table and the legend of its bars name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Wait,
    Build,
    Test,
    /// Getting ready, finishing up, and what no part of it names.
    Others,
}

impl Activity {
    pub(crate) const ALL: [Activity; 4] = [
        Activity::Wait,
        Activity::Build,
        Activity::Test,
        Activity::Others,
    ];

    pub(crate) fn word(self) -> &'static str {
        ["Wait", "Build", "Test", "Other"][self.place()]
    }

    /// The parts of a run that count under it.
    pub(super) fn phases(self) -> impl Iterator<Item = Phase> {
        Phase::ALL.into_iter().filter(move |p| p.activity() == self)
    }

    /// How long a run did it.
    pub(crate) fn of(self, parts: &CommandParts) -> u64 {
        self.phases().map(|phase| phase.of(parts)).sum()
    }

    pub(super) fn place(self) -> usize {
        match self {
            Self::Wait => 0,
            Self::Build => 1,
            Self::Test => 2,
            Self::Others => 3,
        }
    }
}
