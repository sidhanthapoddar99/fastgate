//! Tests of the settings as the pages list and save them, on projects in a temporary folder.

mod save;
mod sources;

use super::*;
use crate::config::load::Find;
use std::collections::BTreeMap;
use tempfile::TempDir;

const MAIN: &str = ".fastgate/fastgate.yaml";
const API: &str = ".fastgate/boundaries/api.yaml";
const RUST: &str = ".fastgate/languages/rust.yaml";
const LOCAL: &str = ".fastgate/local/fastgate.yaml";
const HOME: &str = "fastgate.yaml";

/// A project folder and a home beside it, each with its files.
struct Place {
    _dir: TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Place {
    /// One boundary with two groups of tests, and a value of each kind.
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("folder");
        let (root, home) = (dir.path().join("project"), dir.path().join("home"));
        std::fs::create_dir_all(&home).expect("home");
        let place = Self {
            _dir: dir,
            root,
            home,
        };
        place
            .put(
                "Cargo.toml",
                "[package]\nname = \"api\"\nversion = \"0.1.0\"\n",
            )
            .put("src/lib.rs", "")
            .put(
                MAIN,
                "# the project\nchecks:\n  limit: 5m # each check\n  env:\n    TOKEN: hidden\n    \
                 MODE: fast\nquiet: [unowned-code]\n",
            )
            .put(
                API,
                "paths: [src/**, Cargo.toml]\nlanguage: rust\nlint: false\n\ntest:\n  unit:\n    \
                 reads:\n      - docs/**  # the examples\n  slow:\n    when: asked\n    only: \
                 [slow_]\n    case-limit: 2m\n",
            )
            .put(RUST, "build-type: project\n")
    }

    fn put(self, name: &str, text: &str) -> Self {
        self.write(&self.root.join(name), text);
        self
    }

    fn at_home(self, name: &str, text: &str) -> Self {
        self.write(&self.home.join(name), text);
        self
    }

    fn write(&self, file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("folder");
        std::fs::write(file, text).expect("file");
    }

    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join(name)).unwrap_or_default()
    }

    fn home_text(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.join(name)).unwrap_or_default()
    }

    fn options(&self) -> LoadOptions {
        LoadOptions {
            find: Find::File(self.root.join(MAIN)),
            home: Some(self.home.clone()),
            env: BTreeMap::new(),
            flags: Vec::new(),
            running_version: None,
        }
    }

    /// The options of a command in a folder without a project.
    fn outside(&self) -> LoadOptions {
        LoadOptions {
            find: Find::File(self.root.join("nowhere").join(MAIN)),
            ..self.options()
        }
    }

    fn read(&self) -> Catalogue {
        let read = read(&self.options());
        assert_eq!(read.problems, Vec::<String>::new());
        read
    }

    fn save(&self, layer: Layer, key: &str, change: Change) -> Result<Saved, String> {
        save(&self.options(), layer, key, change)
    }
}

fn entry<'a>(catalogue: &'a Catalogue, key: &str) -> &'a Entry {
    let found = catalogue.entries.iter().find(|entry| entry.key == key);
    found.unwrap_or_else(|| {
        let keys: Vec<_> = catalogue.entries.iter().map(|entry| &entry.key).collect();
        panic!("no {key} in {keys:?}, {:?}", catalogue.problems)
    })
}

fn text(value: &str) -> Change {
    Change::Set(Value::Text(value.to_owned()))
}

fn list(items: &[&str]) -> Change {
    let items = items.iter().map(|item| (*item).to_owned());
    Change::Set(Value::List(items.collect()))
}

#[test]
fn each_key_has_its_kind_its_group_and_its_name() {
    let read = Place::new().read();
    for (key, kind, group, name) in [
        ("checks.limit", "text 90s", "checks", "limit"),
        ("checks.fail-fast", "flag", "checks", "fail-fast"),
        ("checks.reuse", "one of true whole false", "checks", "reuse"),
        ("checks.env.MODE", "text", "checks", "env.MODE"),
        ("min-version", "text 0.9.0", "top level", "min-version"),
        ("quiet", "list", "top level", "quiet"),
        (
            "run-graph",
            "one of off beside decide",
            "top level",
            "run-graph",
        ),
        (
            "vulnerabilities.accept",
            "other",
            "vulnerabilities",
            "accept",
        ),
        ("reserve.cpu", "text 75%", "reserve", "cpu"),
        (
            "retention.listed-runs",
            "number 100 10000",
            "retention",
            "listed-runs",
        ),
        (
            "resources.container-memory",
            "text",
            "resources",
            "container-memory",
        ),
        ("api.paths", "list", "boundary api", "paths"),
        ("api.lint", "flag", "boundary api", "lint"),
        ("api.format", "flag", "boundary api", "format"),
        ("api.unit.reads", "list", "boundary api", "unit.reads"),
        (
            "api.slow.when",
            "one of always change asked",
            "boundary api",
            "slow.when",
        ),
        (
            "languages.rust.build-type",
            "text",
            "language rust",
            "build-type",
        ),
        (
            "languages.rust.profile.debug",
            "text project",
            "language rust",
            "profile.debug",
        ),
    ] {
        let entry = entry(&read, key);
        assert_eq!(said_kind(&entry.kind), kind, "{key}");
        assert_eq!((entry.group.as_str(), entry.name.as_str()), (group, name));
        assert!(!entry.about.is_empty(), "{key}");
    }
    let mut keys = std::collections::BTreeSet::new();
    let twice = read.entries.iter().find(|entry| !keys.insert(&entry.key));
    assert_eq!(twice, None);
}

fn said_kind(kind: &Kind) -> String {
    let words = match kind {
        Kind::Flag => vec!["flag".to_owned()],
        Kind::Number { min, max } => {
            let bounds = [*min, *max].into_iter().flatten();
            let bounds = bounds.map(|bound| bound.to_string());
            ["number".to_owned()].into_iter().chain(bounds).collect()
        }
        Kind::Text { example, .. } => ["text".to_owned()]
            .into_iter()
            .chain(example.clone())
            .collect(),
        Kind::OneOf(values) => {
            let values = values.iter().map(|(value, _)| value.clone());
            ["one of".to_owned()].into_iter().chain(values).collect()
        }
        Kind::List => vec!["list".to_owned()],
        Kind::Other => vec!["other".to_owned()],
    };
    words.join(" ")
}

#[test]
fn each_key_names_the_file_of_each_place_that_may_hold_it() {
    let place = Place::new();
    let read = place.read();
    let (main, api) = (MAIN, API);
    for (key, home, project) in [
        ("checks.limit", Some("fastgate.yaml"), Some(main)),
        ("checks.wrap", None, Some(main)),
        ("reserve.cpu", Some("fastgate.yaml"), None),
        ("show-insights", Some("fastgate.yaml"), None),
        ("api.unit.limit", None, Some(api)),
        (
            "languages.rust.share-builds",
            Some("languages/rust.yaml"),
            Some(RUST),
        ),
        ("languages.rust.build-type", None, Some(RUST)),
    ] {
        let local = project.map(|file| file.replace(".fastgate/", ".fastgate/local/"));
        let want = [
            (Layer::Global, home.map(|file| place.home.join(file))),
            (Layer::Project, project.map(|file| place.root.join(file))),
            (Layer::Local, local.map(|file| place.root.join(file))),
        ];
        let want = want
            .into_iter()
            .filter_map(|(layer, file)| Some((layer, file?)));
        assert_eq!(entry(&read, key).files, want.collect::<Vec<_>>(), "{key}");
    }
}

#[test]
fn the_value_in_force_comes_first_then_each_one_below_it() {
    let place = Place::new()
        .at_home(HOME, "checks: { limit: 1m }\nreserve: { cpu: 50% }\n")
        .put(LOCAL, "checks:\n  limit: 3m\n");
    let mut options = place.options();
    options.env.insert("FASTGATE_LIMIT".into(), "4m".into());
    let read = read(&options);
    let set = &entry(&read, "checks.limit").set;
    let from: Vec<_> = set
        .iter()
        .map(|held| (held.value.as_str(), &held.origin))
        .collect();
    let want = [
        ("\"4m\"", &Origin::Env("FASTGATE_LIMIT".into())),
        ("\"3m\"", &Origin::Layer(Layer::Local)),
        ("\"5m\"", &Origin::Layer(Layer::Project)),
        ("\"1m\"", &Origin::Layer(Layer::Global)),
    ];
    assert_eq!(from, want, "{:?}", read.problems);
    let file = |name: &str, line| format!("{}:{line}", place.root.join(name).display());
    assert_eq!(set[1].file, file(LOCAL, 2));
    assert_eq!(set[2].file, file(MAIN, 3));
    assert_eq!(entry(&read, "reserve.cpu").set[0].value, "\"50%\"");
    // A key that takes the value of a wider one says which.
    let taken = entry(&read, "api.unit.limit");
    assert_eq!(taken.default.as_deref(), Some("\"4m\""));
    let note = taken.note.as_deref();
    assert!(
        note.is_some_and(|note| note.contains("`checks.limit`")),
        "{note:?}"
    );
}

#[test]
fn outside_a_project_only_the_machines_settings_are_listed_with_their_values() {
    let place = Place::new()
        .at_home(HOME, "checks: { limit: 1m }\nshow-insights: false\n")
        .at_home("languages/rust.yaml", "share-builds: false\n");
    let read = read(&place.outside());
    assert_eq!((read.root, read.files.len()), (None, 1));
    let set: Vec<_> = read
        .entries
        .iter()
        .filter(|entry| !entry.set.is_empty())
        .collect();
    let set = set
        .iter()
        .map(|entry| (entry.key.as_str(), entry.set[0].value.as_str()));
    let want = [
        ("checks.limit", "\"1m\""),
        ("languages.rust.share-builds", "false"),
        ("show-insights", "false"),
    ];
    assert_eq!(set.collect::<Vec<_>>(), want);
    let own = |entry: &Entry| entry.files.iter().all(|(layer, _)| *layer == Layer::Global);
    assert!(read.entries.iter().all(own));
}

/// The view shows a mask, and a save of it would write the mask over the secret.
#[test]
fn a_secret_is_shown_masked_and_changed_in_its_file() {
    let place = Place::new();
    let read = place.read();
    let secret = entry(&read, "checks.env.TOKEN");
    assert_eq!(secret.kind, Kind::Other);
    assert!(!secret.set[0].value.contains("hidden"), "{:?}", secret.set);
    let saved = place.save(Layer::Project, "checks.env.TOKEN", text("***"));
    assert!(saved.expect_err("a secret").contains("in the file"));
}

#[test]
fn a_project_that_does_not_load_still_lists_the_machines_settings() {
    let place = Place::new().put(MAIN, "checks: { limit: soon }\n");
    let read = read(&place.options());
    assert!(!read.problems.is_empty());
    assert_eq!(read.root.as_deref(), Some(place.root.as_path()));
    assert_eq!(read.sources, []);
    assert_eq!(
        entry(&read, "reserve.cpu").default.as_deref(),
        Some("\"25%\"")
    );
}
