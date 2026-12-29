//! How a person looks at Activity: its tab, the days, what the graphs count and what colours
//! their bars. It stays when they leave the page, so coming back shows the same.

/// The tabs of the page, in the order `v` turns them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Summary,
    Runs,
    Machine,
    Agents,
    /// The days in view by week and weekday, and the last seven by hour.
    Calendar,
}

impl Tab {
    pub(crate) const ALL: [Tab; 5] = [
        Tab::Summary,
        Tab::Runs,
        Tab::Machine,
        Tab::Agents,
        Tab::Calendar,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Runs => "Runs",
            Self::Machine => "Machine",
            Self::Agents => "Agents",
            Self::Calendar => "Calendar",
        }
    }

    /// Its name in the text that one fastgate hands to the next, as [`Page::handed_name`]: the
    /// calendar was called Activity before the page was.
    ///
    /// [`Page::handed_name`]: crate::pages::Page::handed_name
    pub(crate) fn handed_name(self) -> &'static str {
        match self {
            Self::Calendar => "Activity",
            _ => self.name(),
        }
    }

    /// What the tab answers.
    pub(crate) fn question(self) -> &'static str {
        match self {
            Self::Summary => "How much was tested, at what cost, and by whom?",
            Self::Runs => "How many runs each day, and who started them?",
            Self::Machine => "How much of the machine did testing take?",
            Self::Agents => "How does each agent test?",
            Self::Calendar => "When does testing happen?",
        }
    }
}

/// The one so many places on from `now`, round the end.
pub(crate) fn turned<T: Copy + PartialEq>(all: &[T], now: T, by: i8) -> T {
    let count = isize::try_from(all.len()).unwrap_or(1).max(1);
    let at = all.iter().position(|one| *one == now).unwrap_or(0);
    let on = isize::try_from(at).unwrap_or(0) + isize::from(by);
    usize::try_from(on.rem_euclid(count)).map_or(now, |on| all[on])
}

/// The days the page adds up, today included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Days {
    Today,
    Week,
    Month,
    /// All that the store keeps, which a person can set.
    Kept,
}

impl Days {
    /// The same days as a page's range. Every page has these three.
    pub(crate) fn of(range: super::totals::Range) -> Self {
        use super::totals::Range;
        match range {
            Range::Today => Self::Today,
            Range::Week => Self::Week,
            Range::Month => Self::Month,
        }
    }

    /// The range of the other pages, where they have these days. They do not show all that are kept.
    pub(crate) fn range(self) -> Option<super::totals::Range> {
        use super::totals::Range;
        match self {
            Self::Today => Some(Range::Today),
            Self::Week => Some(Range::Week),
            Self::Month => Some(Range::Month),
            Self::Kept => None,
        }
    }

    /// How many they are at most.
    pub(crate) fn count(self) -> u32 {
        match self {
            Self::Today => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Kept => 365,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Week => "Last 7 days",
            Self::Month => "Last 30 days",
            Self::Kept => "All kept days",
        }
    }

    /// `7 days`, where there is little room.
    pub(crate) fn short(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::Kept => "All days",
        }
    }

    /// `7d`, where even [`Self::short`] would push other choices off the line.
    pub(crate) fn brief(self) -> &'static str {
        match self {
            Self::Today => "1d",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Kept => "All",
        }
    }

    /// The same days before them, in words.
    pub(crate) fn before_name(self) -> &'static str {
        match self {
            Self::Today => "the day before",
            Self::Week => "the week before",
            Self::Month => "the 30 days before",
            Self::Kept => "the days before",
        }
    }
}

/// What a graph counts, in the order `m` turns them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Measure {
    Runs,
    Tests,
    Time,
    Cpu,
}

impl Measure {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Runs => "runs",
            Self::Tests => "tests run",
            Self::Time => "time",
            Self::Cpu => "processor hours",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Runs => Self::Tests,
            Self::Tests => Self::Time,
            Self::Time => Self::Cpu,
            Self::Cpu => Self::Runs,
        }
    }
}

/// What colours the parts of a bar, in the order `b` turns them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Colour {
    Starter,
    Project,
    Result,
}

impl Colour {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Starter => "by who started it",
            Self::Project => "by project",
            Self::Result => "by result",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Starter => Self::Project,
            Self::Project => Self::Result,
            Self::Result => Self::Starter,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Look {
    pub(crate) tab: Tab,
    pub(crate) days: Days,
    pub(crate) measure: Measure,
    pub(crate) colour: Colour,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            tab: Tab::Summary,
            days: Days::Week,
            measure: Measure::Runs,
            colour: Colour::Starter,
        }
    }
}
