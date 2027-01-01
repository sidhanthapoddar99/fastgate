//! How a person looks at Improve. It stays when they leave the page.

/// What is in view beside the list that `fastgate improve` prints by itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Worth {
    /// What that list leaves out is shown too.
    pub(crate) all: bool,
    /// The way that a person chose last. It stays the same one when its status moves it to another
    /// place of its row, or to another row.
    pub(crate) way: Option<Way>,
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

/// One way to change something: an entry of a project. It stands in one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Way {
    pub(crate) project: String,
    pub(crate) key: String,
}

impl Worth {
    /// Which of these entries of `project` a person chose.
    pub(crate) fn chosen<'a>(
        &self,
        project: &str,
        mut keys: impl Iterator<Item = &'a str>,
    ) -> Option<usize> {
        let way = self.way.as_ref().filter(|way| way.project == project)?;
        keys.position(|key| key == way.key)
    }
}

/// The ways to change what a row of Improve names, by their keys, and the one that is chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Ways {
    pub(crate) project: String,
    pub(crate) keys: Vec<String>,
    pub(crate) chosen: usize,
}

impl Ways {
    /// The one `by` places on from the chosen one, round the end.
    pub(crate) fn turned(&self, by: i8) -> Option<Way> {
        let all = i64::try_from(self.keys.len().max(1)).unwrap_or(1);
        let next = i64::try_from(self.chosen).unwrap_or(0) + i64::from(by);
        let key = self.keys.get(usize::try_from(next.rem_euclid(all)).ok()?)?;
        Some(Way {
            project: self.project.clone(),
            key: key.clone(),
        })
    }

    pub(crate) fn hold(&self, way: &Way) -> bool {
        self.project == way.project && self.keys.contains(&way.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_way_of_one_project_is_chosen_wherever_it_stands() {
        let worth = Worth {
            way: Some(Way {
                project: "one".into(),
                key: "b".into(),
            }),
            ..Worth::default()
        };
        assert_eq!(worth.chosen("one", ["a", "b"].into_iter()), Some(1));
        assert_eq!(worth.chosen("one", ["b", "a"].into_iter()), Some(0));
        assert_eq!(worth.chosen("other", ["a", "b"].into_iter()), None);
        assert_eq!(worth.chosen("one", ["a"].into_iter()), None);
    }

    #[test]
    fn the_ways_go_round() {
        let mut ways = Ways {
            project: "one".into(),
            keys: ["a", "b", "c"].map(str::to_owned).to_vec(),
            chosen: 0,
        };
        let turned = |ways: &Ways, by| ways.turned(by).map(|way| way.key);
        assert_eq!(turned(&ways, -1).as_deref(), Some("c"));
        ways.chosen = 2;
        assert_eq!(turned(&ways, 1).as_deref(), Some("a"));
        assert_eq!(Ways::default().turned(1), None);
    }
}
