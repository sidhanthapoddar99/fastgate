//! How a person looks at the work of a run. It stays when they go to another run or another page.

use std::collections::BTreeSet;

/// The two pictures of the same run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Shows {
    /// When each target ran, on the run's own clock.
    #[default]
    TimeLine,
    /// Which of them needed which.
    Graph,
}

impl Shows {
    pub(crate) const ALL: [Self; 2] = [Self::TimeLine, Self::Graph];

    pub(crate) fn other(self) -> Self {
        match self {
            Self::TimeLine => Self::Graph,
            Self::Graph => Self::TimeLine,
        }
    }

    /// Its name in the text that one view hands to the next.
    pub(crate) fn handed_name(self) -> &'static str {
        match self {
            Self::TimeLine => "time-line",
            Self::Graph => "graph",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Shape {
    pub(crate) shows: Shows,
    /// The run whose folded nodes a person opened, and which of them.
    open: Option<(String, Opened)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Opened {
    All,
    These(BTreeSet<String>),
}

impl Shape {
    /// Whether the fold `key` of `run` is open.
    pub(crate) fn is_open(&self, run: &str, key: &str) -> bool {
        match self.open.as_ref().filter(|(of, _)| of == run) {
            Some((_, Opened::All)) => true,
            Some((_, Opened::These(keys))) => keys.contains(key),
            None => false,
        }
    }

    /// Whether any fold of `run` is open.
    pub(crate) fn opens(&self, run: &str) -> bool {
        self.open.as_ref().is_some_and(|(of, _)| of == run)
    }

    /// Opens the fold `key` of `run`.
    pub(crate) fn open(&mut self, run: &str, key: &str) {
        match &mut self.open {
            Some((of, Opened::All)) if of == run => {}
            Some((of, Opened::These(keys))) if of == run => {
                keys.insert(key.to_owned());
            }
            _ => {
                let keys = BTreeSet::from([key.to_owned()]);
                self.open = Some((run.to_owned(), Opened::These(keys)));
            }
        }
    }

    /// Opens every fold of `run`, or closes them all where one is open.
    pub(crate) fn turn(&mut self, run: &str) {
        self.open = match self.opens(run) {
            true => None,
            false => Some((run.to_owned(), Opened::All)),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fold_opens_alone_or_with_all_and_only_in_its_own_run() {
        let mut shape = Shape::default();
        shape.open("a", "tests");
        assert!(shape.is_open("a", "tests") && !shape.is_open("a", "reused"));
        assert!(!shape.is_open("b", "tests"));
        shape.open("a", "reused");
        assert!(shape.is_open("a", "tests") && shape.is_open("a", "reused"));
        shape.turn("a");
        assert!(!shape.opens("a"), "one was open, so all are closed");
        shape.turn("a");
        assert!(shape.is_open("a", "any"));
        shape.open("b", "tests");
        assert!(!shape.opens("a") && shape.is_open("b", "tests"));
    }
}
