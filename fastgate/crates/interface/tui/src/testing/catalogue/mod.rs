//! The settings of the story's project, as the program would hand them to the view: a few of each
//! kind, set in each layer, one overridden by a variable, and one the view does not edit.

mod files;
mod more;
mod save;

pub(crate) use files::text;
pub(crate) use save::save;

use crate::catalogue::{Catalogue, Entry, From, Held, Integration, Kind, Layer};

pub(super) const ROOT: &str = "/home/dev/projects/fastgate/.worktrees/slot-3";
const HOME: &str = "/home/dev/.fastgate";
const MAIN: &str = "fastgate.yaml";

/// What holds every setting that no file of its own holds.
const HERE: &[Layer] = &[Layer::Project, Layer::Local];
const MACHINE: &[Layer] = &[Layer::Global];

/// A layer's main file.
pub(super) fn file(layer: Layer) -> String {
    inside(layer, MAIN)
}

/// A file of the layer, by its path in the layer's folder.
pub(super) fn inside(layer: Layer, name: &str) -> String {
    match layer {
        Layer::Global => format!("{HOME}/{name}"),
        Layer::Project => format!("{ROOT}/.fastgate/{name}"),
        Layer::Local => format!("{ROOT}/.fastgate/local/{name}"),
    }
}

/// The file that holds the settings of a group, and what their keys start with.
fn place(group: &str) -> (String, String) {
    match group.split_once(' ') {
        Some(("boundary", name)) => (format!("boundaries/{name}.yaml"), format!("{name}.")),
        Some(("language", name)) => (
            format!("languages/{name}.yaml"),
            format!("languages.{name}."),
        ),
        Some(_) => (MAIN.to_owned(), String::new()),
        None => (MAIN.to_owned(), format!("{group}.")),
    }
}

/// The setting `name` of a group, which these layers may hold.
pub(super) fn entry(
    layers: &[Layer],
    (group, name): (&str, &str),
    about: &str,
    kind: Kind,
    default: Option<&str>,
) -> Entry {
    let (file, before) = place(group);
    let files = layers.iter().map(|layer| (*layer, inside(*layer, &file)));
    Entry {
        key: format!("{before}{name}"),
        group: group.to_owned(),
        name: name.to_owned(),
        about: about.to_owned(),
        kind,
        default: default.map(str::to_owned),
        files: files.collect(),
        set: Vec::new(),
        note: None,
        setup: None,
    }
}

/// Set in one layer's file, at that line. The one in force is set first.
pub(super) fn at(mut entry: Entry, value: &str, layer: Layer, line: u32) -> Entry {
    let file = entry.file(layer).expect("the layer may hold it");
    let file = format!("{file}:{line}");
    entry.set.push(Held {
        value: value.to_owned(),
        from: From::Layer(layer),
        file,
    });
    entry
}

/// Offered by setup under its own key.
fn offered(mut entry: Entry) -> Entry {
    entry.setup = Some(entry.key.clone());
    entry
}

pub(super) fn one_of(values: &[(&str, &str)]) -> Kind {
    let values = values.iter();
    Kind::OneOf(
        values
            .map(|(value, says)| ((*value).to_owned(), (*says).to_owned()))
            .collect(),
    )
}

pub(super) fn words(example: Option<&str>) -> Kind {
    Kind::Text {
        pattern: None,
        example: example.map(str::to_owned),
    }
}

fn general() -> Vec<Entry> {
    let top = "top level";
    let insights = entry(
        MACHINE,
        (top, "show-insights"),
        "Show hints after a run, such as a test that got slower.",
        Kind::Flag,
        Some("true"),
    );
    vec![
        offered(at(insights, "false", Layer::Global, 2)),
        entry(
            MACHINE,
            (top, "run-graph"),
            "Whether each run writes down what its checks read and gave, and lets that record decide what runs.",
            one_of(&[
                ("decide", "the run graph decides what runs"),
                ("beside", "it is kept with the passes"),
                ("off", "nothing is written"),
            ]),
            Some("\"decide\""),
        ),
        entry(
            MACHINE,
            (top, "check-updates"),
            "Look once a day for a newer fastgate.",
            Kind::Flag,
            Some("true"),
        ),
        at(
            entry(
                &[Layer::Project],
                (top, "min-version"),
                "The oldest fastgate that may run this project.",
                words(Some("0.9.0")),
                None,
            ),
            "\"0.9.0\"",
            Layer::Project,
            2,
        ),
    ]
}

fn checks() -> Vec<Entry> {
    let everywhere = &Layer::ALL;
    let limit = entry(
        everywhere,
        ("checks", "limit"),
        "How long one whole check may take.",
        words(Some("90s")),
        Some("\"60m\""),
    );
    let limit = at(limit, "\"4m\"", Layer::Local, 2);
    let mut case = entry(
        everywhere,
        ("checks", "case-limit"),
        "How long one single test may take.",
        words(Some("90s")),
        Some("\"30s\""),
    );
    case.set.push(Held {
        value: "\"2s\"".into(),
        from: From::Env("FASTGATE_CASE_LIMIT".into()),
        file: String::new(),
    });
    let parallel = entry(
        everywhere,
        ("checks", "parallel"),
        "Whether tests and tools may use more than one thread at once.",
        Kind::Flag,
        Some("true"),
    );
    let reuse = entry(
        HERE,
        ("checks", "reuse"),
        "Which earlier passes count.",
        one_of(&[
            ("true", "the pass of every single test"),
            ("whole", "the pass of a whole check only"),
            ("false", "none"),
        ]),
        Some("true"),
    );
    vec![
        at(limit, "\"6m\"", Layer::Project, 5),
        at(case, "\"5s\"", Layer::Project, 6),
        at(parallel, "false", Layer::Project, 7),
        at(reuse, "\"whole\"", Layer::Project, 8),
    ]
}

fn boundary() -> Vec<Entry> {
    let core = "boundary core";
    let paths = entry(
        HERE,
        (core, "paths"),
        "The files that belong to this boundary, as globs from the project's root.",
        Kind::List,
        None,
    );
    let globs = "[\"crates/**\", \"Cargo.toml\", \"Cargo.lock\"]";
    let language = entry(
        HERE,
        (core, "language"),
        "The language of its files, which decides its tools.",
        one_of(&[
            ("rust", "Clippy, rustfmt and the tests of Cargo"),
            ("go", "go test"),
        ]),
        None,
    );
    let mut limit = entry(
        HERE,
        (core, "unit.limit"),
        "How long the whole group may take.",
        words(Some("90s")),
        Some("\"4m\""),
    );
    limit.note = Some("Nothing sets it here, so it has the value of `checks.limit`.".into());
    let accept = entry(
        HERE,
        ("vulnerabilities", "accept"),
        "Known vulnerabilities that do not fail the gate until a day.",
        Kind::Other,
        None,
    );
    vec![
        at(paths, globs, Layer::Project, 2),
        at(language, "\"rust\"", Layer::Project, 3),
        limit,
        at(accept, "1 entry", Layer::Project, 11),
    ]
}

/// Every setting the story shows.
pub(crate) fn story() -> Catalogue {
    let mut entries = general();
    entries.extend(checks());
    entries.extend(boundary());
    entries.extend(more::entries());
    Catalogue {
        root: Some(ROOT.to_owned()),
        files: Layer::ALL.iter().map(|l| (*l, file(*l))).collect(),
        entries,
        sources: files::sources(),
        problems: Vec::new(),
    }
}

/// The agents the story's skill can be added to.
pub(crate) fn integrations() -> Vec<Integration> {
    vec![Integration {
        agent: "Claude Code".into(),
        steps: vec![(
            "Add the plugin's marketplace".into(),
            "/plugin marketplace add example/marketplace".into(),
        )],
    }]
}
