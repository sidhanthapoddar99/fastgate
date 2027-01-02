//! What `?` says on Activity: its words, and for the numbers in view what they leave out.

use super::data::Data;
use crate::cx::Cx;
use crate::fmt;

pub(super) const ABOUT: &str = "Who runs fastgate, how often, and what: agents and people, from \
    every run the store keeps, with its tests and its cost. `v` turns the tabs, `t` the days, `m` what the graphs count and `b` what \
    colours the bars. The selected row is the column the graph marks.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Runs",
        "The times that fastgate checked something. Older ones can be a gate, a lint or a typecheck.",
    ),
    (
        "Tests run",
        "Test cases that ran, passed or not. A run that kept no count is left out and said.",
    ),
    (
        "Time",
        "The whole time of each run added up, waiting included.",
    ),
    (
        "Threads busy",
        "Processor time over the time it covers: how many threads were busy on average.",
    ),
    (
        "In runs",
        "Processor time over the runs' own time: the threads busy while a run ran.",
    ),
    (
        "Used at most",
        "The largest memory one check reached. Runs at the same time are not added up.",
    ),
    (
        "Reserved",
        "The largest memory one run was granted by the queue.",
    ),
    (
        "Waited",
        "Runs that waited for memory before they could start.",
    ),
    ("Red", "Runs that failed or were stopped."),
    (
        "Sessions",
        "Agent sessions that started runs. Counted over every project.",
    ),
    (
        "Between",
        "The usual time between two runs of one session that follow each other.",
    ),
    (
        "To green",
        "The usual number of runs from a red run to the next green one, in one session.",
    ),
    (
        "·",
        "No numbers: the store keeps none from then. A blank is a real zero.",
    ),
];

pub(super) fn explain(cx: &Cx<'_>, data: &Data) -> Vec<(String, String)> {
    let tab = cx.scope.look.tab;
    let mut said = vec![(tab.name().to_owned(), tab.question().to_owned())];
    let a = &data.now;
    let missing = [
        (a.tests_unknown, "Tests run", "kept no count of their tests"),
        (a.cpu_unknown, "Processor", "kept no processor time"),
        (
            a.parts_unknown,
            "Time parts",
            "kept no split of building, testing and waiting",
        ),
        (a.peak_unknown, "Memory", "kept no peak memory"),
    ];
    for (n, name, why) in missing.into_iter().filter(|m| m.0 > 0) {
        let runs = fmt::count(n, "run", "runs");
        said.push((
            name.to_owned(),
            format!("{runs} {why}, so the sum leaves them out."),
        ));
    }
    if data.before.is_none() {
        let before = cx.scope.look.days.before_name();
        said.push((
            "Against".into(),
            format!(
                "The store does not keep all of {before}, so there is nothing to compare with."
            ),
        ));
    }
    if data.left_out > 0 {
        let groups = fmt::number(data.left_out);
        said.push((
            "Left out".into(),
            format!("{groups} of the smallest groups were not read, so the page stays quick."),
        ));
    }
    said
}
