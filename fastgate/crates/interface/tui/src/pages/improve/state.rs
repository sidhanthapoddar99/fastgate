//! Where a suggestion stands.

use crate::theme::Role;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    NotStarted,
    InProgress,
    Fixed,
    Dropped,
    /// A person called it fixed, and an analysis since found it again.
    NotAddressed,
    /// It stopped with another version of fastgate than the one that last held it.
    Gone,
    /// A word this view does not know, from a newer fastgate.
    Unknown,
}

impl State {
    pub(super) fn of(word: &str) -> Self {
        match word {
            "not-started" => Self::NotStarted,
            "in-progress" => Self::InProgress,
            "fixed" => Self::Fixed,
            "dropped" => Self::Dropped,
            "not-addressed" => Self::NotAddressed,
            "gone" => Self::Gone,
            _ => Self::Unknown,
        }
    }

    pub(super) fn words(self) -> &'static str {
        match self {
            Self::NotStarted => "not started",
            Self::InProgress => "in progress",
            Self::Fixed => "fixed",
            Self::Dropped => "dropped",
            Self::NotAddressed => "not addressed",
            Self::Gone => "gone",
            Self::Unknown => crate::fmt::UNKNOWN,
        }
    }

    /// Its sign in the list, for one that is not at the start.
    pub(super) fn sign(self) -> &'static str {
        match self {
            Self::NotStarted => "",
            Self::InProgress => "▸",
            Self::Fixed => "✓",
            Self::Dropped | Self::Gone => "–",
            Self::NotAddressed => "!",
            Self::Unknown => "?",
        }
    }

    /// Open ones in the colour of what is left to do, closed ones dim.
    pub(super) fn role(self) -> Role {
        match self {
            Self::NotAddressed => Role::Warn,
            Self::InProgress => Role::Info,
            Self::Fixed => Role::Ok,
            Self::Dropped | Self::Gone | Self::Unknown => Role::Dim,
            Self::NotStarted => Role::Text,
        }
    }

    /// The status `x` sets next, as the program takes it: started, then fixed, then dropped,
    /// then open again.
    pub(super) fn next(self) -> &'static str {
        match self {
            Self::NotStarted | Self::NotAddressed | Self::Unknown => "in-progress",
            Self::InProgress => "fixed",
            Self::Fixed | Self::Gone => "dropped",
            Self::Dropped => "not-started",
        }
    }

    pub(super) fn closed(self) -> bool {
        matches!(self, Self::Fixed | Self::Dropped | Self::Gone)
    }

    /// The order the Status sort takes: what needs a person first, then what is open, then closed.
    pub(super) fn rank(self) -> u64 {
        match self {
            Self::NotAddressed => 0,
            Self::InProgress => 1,
            Self::NotStarted => 2,
            Self::Unknown => 3,
            Self::Fixed => 4,
            Self::Dropped => 5,
            Self::Gone => 6,
        }
    }
}
