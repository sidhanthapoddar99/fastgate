//! The story's other settings: the checks, the machine's room and storage, the languages, a
//! second boundary and target, and the block every boundary shares. Nothing is experimental.

use super::{ROOT, duration, entry, held, main_files, size};
use crate::catalogue::{Entry, From, Held, Kind, Layer};

fn flag(key: &str, group: &str, about: &str, default: bool) -> Entry {
    entry(key, group, about, Kind::Flag, Some(&default.to_string()))
}

fn one_of(key: &str, group: &str, about: &str, values: &[(&str, &str)], default: &str) -> Entry {
    let values = values
        .iter()
        .map(|(v, m)| ((*v).to_owned(), (*m).to_owned()));
    entry(
        key,
        group,
        about,
        Kind::OneOf(values.collect()),
        Some(default),
    )
}

/// Set in one layer's file, at that line.
fn at(mut entry: Entry, value: &str, layer: Layer, line: u32) -> Entry {
    entry.set.push(held(value, layer, line));
    entry
}

/// Kept in this layer's file alone.
fn only(mut entry: Entry, layers: &[Layer]) -> Entry {
    entry.files = main_files(layers);
    entry
}

/// Set in another of the project's files.
fn other(mut entry: Entry, value: &str, file: &str) -> Entry {
    entry.set.push(Held {
        value: value.to_owned(),
        from: From::Other,
        file: format!("{ROOT}/{file}"),
    });
    entry
}

fn checks() -> Vec<Entry> {
    vec![
        at(
            flag(
                "lint.fix",
                "lint",
                "Whether lint fixes what it safely can before it reports.",
                false,
            ),
            "true",
            Layer::Local,
            3,
        ),
        one_of(
            "format.mode",
            "format",
            "Whether format rewrites files or only says which ones differ.",
            &[
                ("check", "says which files differ"),
                ("write", "rewrites them in place"),
            ],
            "\"check\"",
        ),
        entry(
            "typecheck.budget",
            "typecheck",
            "How long one typecheck may take.",
            duration(),
            Some("\"5m\""),
        ),
        flag(
            "warnings.unowned-paths",
            "warnings",
            "Warn about a changed file no boundary owns.",
            true,
        ),
    ]
}

fn machine() -> Vec<Entry> {
    let mut clean = entry(
        "retention.clean-old-builds",
        "retention",
        "After how many days unused Rust build files are removed; 0 keeps them.",
        Kind::Number {
            min: Some(0),
            max: Some(30),
        },
        Some("2"),
    );
    clean = at(only(clean, &[Layer::Global]), "2", Layer::Global, 8);
    clean.setup = Some("retention.clean-old-builds".into());
    vec![
        only(
            entry(
                "ram.budget",
                "ram",
                "The memory every run on this machine may use together.",
                size(),
                None,
            ),
            &[Layer::Global],
        ),
        clean,
        entry(
            "cache.env-mode",
            "cache",
            "Which environment variables a stored pass is keyed by.",
            Kind::OneOf(vec![
                ("strict".into(), "every variable a tool reads".into()),
                ("named".into(), "only the ones a target names".into()),
            ]),
            Some("\"strict\""),
        ),
        at(
            entry(
                "log.keep",
                "log",
                "How many runs' logs are kept.",
                Kind::Number {
                    min: Some(1),
                    max: None,
                },
                Some("50"),
            ),
            "100",
            Layer::Global,
            11,
        ),
        only(
            entry(
                "db.path",
                "db",
                "Where the store of runs and timings lives.",
                Kind::Text {
                    pattern: None,
                    example: None,
                },
                None,
            ),
            &[Layer::Global],
        ),
    ]
}

fn languages() -> Vec<Entry> {
    let list = |key: &str, group: &str, about: &str| entry(key, group, about, Kind::List, None);
    vec![
        at(
            flag(
                "rust.test.doctests",
                "rust test",
                "Whether a Rust target's doctests run with its tests.",
                true,
            ),
            "false",
            Layer::Project,
            22,
        ),
        flag(
            "rust.no-deps",
            "rust",
            "Whether Clippy leaves dependencies out.",
            true,
        ),
        list(
            "python.paths",
            "python",
            "Where Python's tests are, from the project's root.",
        ),
        one_of(
            "typescript.runner",
            "typescript",
            "What runs TypeScript's tests.",
            &[("vitest", "Vitest"), ("jest", "Jest")],
            "\"vitest\"",
        ),
        list("go.tags", "go", "Build tags every Go command takes."),
    ]
}

fn boundaries() -> Vec<Entry> {
    let project = [Layer::Project];
    let docs = one_of(
        "boundaries.docs",
        "boundaries",
        "Whether the documents a test reads count toward every boundary.",
        &[
            ("exclude", "only those a boundary names"),
            ("include", "every one a test opens"),
        ],
        "\"exclude\"",
    );
    let ignore = entry(
        "boundary.core.ignore",
        "boundary core",
        "Files of the boundary that no test reads.",
        Kind::List,
        None,
    );
    let web = entry(
        "boundary.web.paths",
        "boundary web",
        "The files that belong to this boundary.",
        Kind::List,
        None,
    );
    let runner = entry(
        "target.web.runner",
        "target web",
        "What runs this target's tests.",
        Kind::Text {
            pattern: None,
            example: None,
        },
        None,
    );
    vec![
        at(only(docs, &project), "\"exclude\"", Layer::Project, 2),
        at(
            only(ignore, &project),
            "[\"src/gen/**\"]",
            Layer::Project,
            0,
        )
        .with_file(".fastgate/boundaries/core.toml:6"),
        at(
            only(web, &project),
            "[\"web/**\", \"package.json\"]",
            Layer::Project,
            0,
        )
        .with_file(".fastgate/boundaries/web.toml:1"),
        other(
            only(runner, &[Layer::Project, Layer::Local]),
            "\"vitest\"",
            ".fastgate/boundaries/web.toml:7",
        ),
    ]
}

/// The value's file, when it is not the layer's own.
trait WithFile {
    fn with_file(self, file: &str) -> Self;
}

impl WithFile for Entry {
    fn with_file(mut self, file: &str) -> Self {
        if let Some(held) = self.set.last_mut() {
            held.file = format!("{ROOT}/{file}");
        }
        self
    }
}

pub(super) fn entries() -> Vec<Entry> {
    let mut all = checks();
    all.extend(machine());
    all.extend(languages());
    all.extend(boundaries());
    all
}
