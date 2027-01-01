//! How a person looks at Improve. It stays when they leave the page.

/// What is in view beside the list that `fastgate improve` prints by itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Worth {
    /// What that list leaves out is shown too.
    pub(crate) all: bool,
    /// The way that a person chose last: its row and its suggestion, each by its key. It stays the
    /// same one when its status moves it to another place.
    pub(crate) way: Option<(String, String)>,
    pub(crate) shows: Shows,
}

/// Which rows the list holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Shows {
    #[default]
    All,
    Warnings,
    Ignored,
}

impl Shows {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::All => Self::Warnings,
            Self::Warnings => Self::Ignored,
            Self::Ignored => Self::All,
        }
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Warnings => "warnings",
            Self::Ignored => "ignored",
        }
    }
}

impl Worth {
    /// Which of its ways a person chose in this row.
    pub(crate) fn chosen<'a>(
        &self,
        row: &str,
        mut ways: impl Iterator<Item = &'a str>,
    ) -> Option<usize> {
        let (of, chosen) = self.way.as_ref()?;
        ways.position(|way| of == row && way == chosen)
    }
}

/// The ways to change what a row of Improve names, by their keys, and the one that is chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Ways {
    pub(crate) keys: Vec<String>,
    pub(crate) chosen: usize,
}

impl Ways {
    /// The one `by` places on from the chosen one, round the end.
    pub(crate) fn turned(&self, by: i8) -> Option<&String> {
        let all = i64::try_from(self.keys.len().max(1)).unwrap_or(1);
        let next = i64::try_from(self.chosen).unwrap_or(0) + i64::from(by);
        self.keys.get(usize::try_from(next.rem_euclid(all)).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_way_is_chosen_in_one_row_wherever_it_stands_there() {
        let worth = Worth {
            way: Some(("row".into(), "b".into())),
            ..Worth::default()
        };
        assert_eq!(worth.chosen("row", ["a", "b"].into_iter()), Some(1));
        assert_eq!(worth.chosen("row", ["b", "a"].into_iter()), Some(0));
        assert_eq!(worth.chosen("other", ["a", "b"].into_iter()), None);
        assert_eq!(worth.chosen("row", ["a"].into_iter()), None);
    }

    #[test]
    fn the_ways_go_round() {
        let mut ways = Ways {
            keys: ["a", "b", "c"].map(str::to_owned).to_vec(),
            chosen: 0,
        };
        assert_eq!(ways.turned(-1).map(String::as_str), Some("c"));
        ways.chosen = 2;
        assert_eq!(ways.turned(1).map(String::as_str), Some("a"));
        assert_eq!(Ways::default().turned(1), None);
    }
}
