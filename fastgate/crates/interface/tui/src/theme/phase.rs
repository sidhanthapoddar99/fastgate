//! The five parts of a run, the same everywhere: a fill, words and, in each theme, a colour.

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

    pub(super) fn place(self) -> usize {
        match self {
            Self::Waited => 0,
            Self::Ready => 1,
            Self::Built => 2,
            Self::Tested => 3,
            Self::Finished => 4,
        }
    }
}
