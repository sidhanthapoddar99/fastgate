//! The mypy graph and summary receipts in the order the checker emits them.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Reading,
    Graph(usize),
    Stopped,
    StoppedAfterGraph(usize),
    Finished,
}

#[derive(Clone, Copy)]
pub(super) enum Record<'a> {
    Progress,
    Source(&'a str),
    Graph(usize),
    Stopped,
    Summary(usize, usize),
}

impl<'a> Record<'a> {
    pub(super) fn read(words: &'a str) -> Result<Self, &'static str> {
        if let Some(value) = words.strip_prefix("Build finished in ") {
            let (modules, errors) =
                super::summary_counts(value).ok_or("invalid mypy build summary")?;
            Ok(Self::Summary(modules, errors))
        } else if let Some(value) = words.strip_prefix("Loaded graph with ") {
            super::graph_size(value)
                .map(Self::Graph)
                .ok_or("invalid mypy graph record")
        } else if let Some(source) = words.strip_prefix("Found source:") {
            Ok(Self::Source(source.trim_start()))
        } else if matches!(
            words,
            "Bailing due to parse errors" | "Bailing due to blocking errors"
        ) {
            Ok(Self::Stopped)
        } else {
            Ok(Self::Progress)
        }
    }
}

impl Phase {
    pub(super) fn advance(self, record: Record<'_>, failed: bool) -> Result<Self, &'static str> {
        match (self, record) {
            (Self::Finished, _) => Err("unexpected mypy output after its build summary"),
            (
                Self::Graph(expected) | Self::StoppedAfterGraph(expected),
                Record::Summary(count, _),
            ) if count != expected => Err("the mypy graph and build module counts disagree"),
            (_, Record::Summary(..)) => Ok(Self::Finished),
            (Self::Stopped | Self::StoppedAfterGraph(_), _) => {
                Err("unexpected mypy progress after it stopped the build")
            }
            (Self::Reading, Record::Graph(count)) => Ok(Self::Graph(count)),
            (Self::Graph(_), Record::Graph(_)) => Err("repeated mypy graph record"),
            (Self::Graph(_), Record::Source(_)) => {
                Err("mypy discovered a source after loading its graph")
            }
            (Self::Reading, Record::Stopped) if failed => Ok(Self::Stopped),
            (Self::Graph(count), Record::Stopped) if failed => Ok(Self::StoppedAfterGraph(count)),
            (_, Record::Stopped) => Err("mypy stopped the build without a matching failure"),
            (_, Record::Source(_) | Record::Progress) => Ok(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Phase::*, Record};

    #[test]
    fn the_mypy_graph_receipt_transitions_with_the_output_protocol() {
        for (phase, record, failure, expected) in [
            (Reading, Record::Progress, false, Some(Reading)),
            (Reading, Record::Source("a"), false, Some(Reading)),
            (Reading, Record::Graph(1), false, Some(Graph(1))),
            (Reading, Record::Summary(1, 0), false, Some(Finished)),
            (Reading, Record::Stopped, true, Some(Stopped)),
            (Reading, Record::Stopped, false, None),
            (Graph(1), Record::Progress, false, Some(Graph(1))),
            (Graph(1), Record::Source("a"), false, None),
            (Graph(1), Record::Graph(1), false, None),
            (Graph(1), Record::Summary(2, 0), false, None),
            (Graph(1), Record::Summary(1, 0), false, Some(Finished)),
            (Graph(1), Record::Stopped, true, Some(StoppedAfterGraph(1))),
            (Graph(1), Record::Stopped, false, None),
            (Stopped, Record::Summary(0, 1), true, Some(Finished)),
            (Stopped, Record::Progress, true, None),
            (
                StoppedAfterGraph(1),
                Record::Summary(1, 1),
                true,
                Some(Finished),
            ),
            (StoppedAfterGraph(1), Record::Summary(2, 1), true, None),
            (StoppedAfterGraph(1), Record::Graph(1), true, None),
            (Finished, Record::Progress, false, None),
            (Finished, Record::Summary(1, 0), false, None),
        ] {
            assert_eq!(phase.advance(record, failure).ok(), expected);
        }
    }
}
