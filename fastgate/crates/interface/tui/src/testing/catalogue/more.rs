//! The story's other settings: the machine's room and storage, the languages, and a second
//! boundary, which a person's own file changes too.

use super::{HERE, MACHINE, at, entry, offered, one_of, words};
use crate::catalogue::{Entry, Kind, Layer};

fn number(min: i64, max: Option<i64>) -> Kind {
    Kind::Number {
        min: Some(min),
        max,
    }
}

fn machine() -> Vec<Entry> {
    let of = |place, about, kind, default| entry(MACHINE, place, about, kind, default);
    let cpu = of(
        ("reserve", "cpu"),
        "The cores that stay free for other programs.",
        words(Some("25%")),
        Some("\"25%\""),
    );
    let memory = of(
        ("reserve", "memory"),
        "The memory that stays free for other programs.",
        words(Some("8GiB")),
        None,
    );
    let container = of(
        ("resources", "container-memory"),
        "The memory that one container of a test may use.",
        words(Some("8GiB")),
        None,
    );
    vec![
        offered(at(cpu, "\"90%\"", Layer::Global, 5)),
        memory,
        container,
    ]
}

fn storage() -> Vec<Entry> {
    let of = |place, about, kind, default| entry(MACHINE, place, about, kind, default);
    let passes = of(
        ("retention", "max-pass-bytes"),
        "The room of one project's stored passes, in bytes.",
        number(0, None),
        Some("536870912"),
    );
    let clean = of(
        ("retention", "old-builds-after-days"),
        "After how many days unused Rust build files are removed. 0 keeps them.",
        number(0, None),
        Some("3 >harbor"),
    );
    let listed = of(
        ("retention", "listed-runs"),
        "How many of the last runs the live view lists.",
        number(100, Some(10_000)),
        Some("1000"),
    );
    let dir = of(("log", "dir"), "The folder of the logs.", words(None), None);
    vec![
        offered(passes),
        offered(at(clean, "3 >harbor", Layer::Global, 9)),
        at(listed, "2500", Layer::Global, 8),
        dir,
    ]
}

fn languages() -> Vec<Entry> {
    let rust = "language rust";
    let debug = entry(
        HERE,
        (rust, "profile.debug"),
        "How much a debugger can see of what the tests build.",
        words(Some("line-tables-only")),
        Some("0"),
    );
    let share = one_of(&[
        ("auto", "where it is safe"),
        ("true", "always"),
        ("false", "never"),
    ]);
    vec![
        entry(
            HERE,
            (rust, "no-deps"),
            "Whether Clippy leaves dependencies out.",
            Kind::Flag,
            Some("true"),
        ),
        at(debug, "\"line-tables-only\"", Layer::Project, 2),
        entry(
            &Layer::ALL,
            (rust, "target-dir"),
            "The folder where Cargo builds.",
            words(None),
            None,
        ),
        entry(
            &Layer::ALL,
            (rust, "share-builds"),
            "Whether the project's folders share what Cargo built.",
            share,
            Some("\"auto\""),
        ),
        entry(
            HERE,
            ("language python", "split"),
            "Run the test files in several groups side by side.",
            Kind::Flag,
            Some("true"),
        ),
        entry(
            HERE,
            ("language typescript", "runtime"),
            "For Vitest: the program that runs it.",
            one_of(&[("node", "Node.js"), ("bun", "Bun")]),
            Some("\"node\""),
        ),
        entry(
            HERE,
            ("language go", "trimpath"),
            "Leave the folder's path out of the build, so worktrees share it.",
            Kind::Flag,
            Some("true"),
        ),
    ]
}

fn web() -> Vec<Entry> {
    let web = "boundary web";
    let paths = entry(
        HERE,
        (web, "paths"),
        "The files that belong to this boundary, as globs from the project's root.",
        Kind::List,
        None,
    );
    let limit = entry(
        HERE,
        (web, "unit.limit"),
        "How long the whole group may take.",
        words(Some("90s")),
        Some("\"4m\""),
    );
    vec![
        at(paths, "[\"web/**\", \"package.json\"]", Layer::Project, 1),
        at(limit, "\"9m\"", Layer::Local, 3),
    ]
}

pub(super) fn entries() -> Vec<Entry> {
    let mut all = machine();
    all.extend(storage());
    all.extend(languages());
    all.extend(web());
    all
}
