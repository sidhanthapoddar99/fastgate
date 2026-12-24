//! Tests of the catalogue and its writer, on projects written to a temporary folder.

mod own_files;
mod sources;

use super::*;
use crate::config::load::Find;
use std::collections::BTreeMap;
use tempfile::TempDir;

const PROJECT: &str = "\
[boundary.core]
paths = ['src/**']

# the tests
[test]
fail-fast = false
budget = '2m'

[target.py]
boundary = 'core'
runner = 'pytest'
";

/// What `PROJECT` leaves in `fastgate.toml`; the rest is in the boundary's file.
const GENERAL: &str = "\
# the tests
[test]
fail-fast = false
budget = '2m'
";

/// A project folder and a home beside it, each with its files.
struct Place {
    _dir: TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Place {
    fn new(project: &str) -> Self {
        let dir = tempfile::tempdir().expect("folder");
        let (root, home) = (dir.path().join("project"), dir.path().join("home"));
        std::fs::create_dir_all(&root).expect("project");
        std::fs::create_dir_all(&home).expect("home");
        crate::config::migrate::write_test_project(root.join(PROJECT_FILE), project)
            .expect("project file");
        Self {
            _dir: dir,
            root,
            home,
        }
    }

    /// The same project with `more.toml` as an include.
    fn including_more() -> Self {
        let place = Self::new(PROJECT);
        let project = format!("[general]\ninclude = ['more.toml']\n{GENERAL}");
        std::fs::write(place.root.join(PROJECT_FILE), project).expect("project");
        place.write("more.toml", "[test]\nparallel = false\n");
        place
    }

    fn write(&self, name: &str, text: &str) -> &Self {
        let (folder, file) = match name {
            GLOBAL_FILE => (&self.home, name),
            _ => (&self.root, name),
        };
        std::fs::write(folder.join(file), text).expect("file");
        self
    }

    fn text(&self, layer: Layer) -> String {
        let file = Places::new(Some(&self.home), Some(&self.root)).file(layer);
        std::fs::read_to_string(file.expect("a file")).unwrap_or_default()
    }

    fn options(&self) -> LoadOptions {
        LoadOptions {
            find: Find::File(self.root.join(PROJECT_FILE)),
            home: Some(self.home.clone()),
            env: BTreeMap::new(),
            flags: Vec::new(),
            running_version: None,
        }
    }

    fn read(&self) -> Catalogue {
        read(&self.options())
    }

    fn save(&self, layer: Layer, key: &str, change: Change) -> Result<Saved, String> {
        save(&self.options(), layer, key, change)
    }
}

fn entry<'a>(catalogue: &'a Catalogue, key: &str) -> &'a Entry {
    let found = catalogue.entries.iter().find(|e| e.key == key);
    found.unwrap_or_else(|| panic!("no {key} in {:#?}", catalogue.problems))
}

fn text(value: &str) -> Change {
    Change::Set(Value::Text(value.to_owned()))
}

#[test]
fn each_key_has_the_kind_its_schema_gives() {
    let read = Place::new(PROJECT).read();
    assert_eq!(read.problems, Vec::<String>::new());
    assert_eq!(entry(&read, "test.fail-fast").kind, Kind::Flag);
    let age = &entry(&read, "retention.old-builds-after-days").kind;
    assert!(matches!(age, Kind::Number { min: Some(0), .. }), "{age:?}");
    let budget = &entry(&read, "test.budget").kind;
    assert!(
        matches!(budget, Kind::Text { example: Some(e), .. } if e == "90s"),
        "{budget:?}"
    );
    let Kind::OneOf(tiers) = &entry(&read, "general.tier").kind else {
        panic!("tier is one of its words");
    };
    let words: Vec<&str> = tiers.iter().map(|t| t.0.as_str()).collect();
    assert_eq!(words, ["fast", "heavy"]);
    assert_eq!(entry(&read, "boundary.core.paths").kind, Kind::List);
    assert_eq!(entry(&read, "rule").kind, Kind::Other);
    let runner = entry(&read, "target.py.runner");
    assert_eq!(runner.group, "target py");
    assert!(matches!(&runner.kind, Kind::OneOf(w) if w.iter().any(|(v, _)| v == "pytest")));
}

#[test]
fn each_key_lists_the_files_that_may_hold_it() {
    let read = Place::new(PROJECT).read();
    let layers = |key: &str| entry(&read, key).layers.clone();
    assert_eq!(layers("test.budget"), Layer::ALL);
    assert_eq!(layers("reserve.cpu"), [Layer::Global]);
    assert_eq!(
        layers("boundary.core.paths"),
        [Layer::Project, Layer::Local]
    );
    assert_eq!(layers("general.include"), [Layer::Project]);
    assert!(entry(&read, "boundary.core.paths").note.is_some());
    assert!(entry(&read, "test.budget").note.is_none());
}

#[test]
fn a_machine_key_of_a_shared_section_is_listed_and_saved_for_the_machine_alone() {
    const KEY: &str = "general.check-updates";
    let place = Place::new(PROJECT);
    let read = place.read();
    let listed = entry(&read, KEY);
    assert_eq!(listed.layers, [Layer::Global]);
    assert_eq!(listed.kind, Kind::Flag);
    assert_eq!(listed.default.as_deref(), Some("true"));
    let off = || Change::Set(Value::Flag(false));
    let project = place.save(Layer::Project, KEY, off());
    assert!(project.expect_err("global only").contains("global"));
    let saved = place.save(Layer::Global, KEY, off()).expect("saved");
    assert_eq!(saved.in_force.map(|h| h.value), Some("false".into()));
    assert_eq!(
        place.text(Layer::Global),
        "[general]\ncheck-updates = false\n"
    );
    assert_eq!(place.read().problems, Vec::<String>::new());
}

#[test]
fn the_value_in_force_comes_first_then_each_one_below_it() {
    let place = Place::new(PROJECT);
    place
        .write(GLOBAL_FILE, "[test]\nbudget = '1m'\n")
        .write(LOCAL_FILE, "[test]\nbudget = '3m'\n");
    let mut options = place.options();
    options.env.insert("FASTGATE_BUDGET".into(), "4m".into());
    let read = read(&options);
    let set = &entry(&read, "test.budget").set;
    let from: Vec<&Origin> = set.iter().map(|h| &h.origin).collect();
    assert_eq!(
        from,
        [
            &Origin::Env("FASTGATE_BUDGET".into()),
            &Origin::Layer(Layer::Local),
            &Origin::Layer(Layer::Project),
            &Origin::Layer(Layer::Global),
        ]
    );
    assert_eq!(set[2].value, "\"2m\"");
    assert!(set[2].file.ends_with("fastgate.toml:4"), "{}", set[2].file);
}

#[test]
fn a_value_in_an_included_file_comes_from_another_file() {
    let place = Place::including_more();
    let read = place.read();
    let parallel = &entry(&read, "test.parallel").set[0];
    assert_eq!(
        (parallel.origin.clone(), parallel.value.as_str()),
        (Origin::Other, "false")
    );
    assert!(parallel.file.contains("more.toml"), "{}", parallel.file);
}

#[test]
fn outside_a_project_only_the_machine_settings_are_listed() {
    let place = Place::new(PROJECT);
    let mut options = place.options();
    options.find = Find::File(place.root.join("nowhere").join(PROJECT_FILE));
    let read = read(&options);
    assert_eq!(read.root, None);
    assert_eq!(read.files.len(), 1);
    assert!(read.entries.iter().any(|e| e.key == "reserve.cpu"));
    assert!(!read.entries.iter().any(|e| e.key.starts_with("boundary")));
}

#[test]
fn a_key_under_a_name_goes_under_its_table_and_a_new_file_holds_only_it() {
    let place = Place::new(PROJECT);
    let saved = place.save(
        Layer::Project,
        "rust.test.parallel",
        Change::Set(Value::Flag(false)),
    );
    let saved = saved.expect("saved");
    assert!(saved.changed);
    assert_eq!(saved.in_force.map(|h| h.value), Some("false".into()));
    let project = place.text(Layer::Project);
    assert!(
        project.ends_with("[rust.test]\nparallel = false\n"),
        "{project}"
    );
    let local = place.save(Layer::Local, "target.py.timeout", text("7m"));
    assert_eq!(
        local.expect("saved").in_force.map(|h| h.origin),
        Some(Origin::Layer(Layer::Local))
    );
    assert_eq!(place.text(Layer::Local), "[target.py]\ntimeout = \"7m\"\n");
}

#[test]
fn a_list_and_a_word_are_written_as_the_schema_takes_them() {
    let place = Place::new(PROJECT);
    let list = Change::Set(Value::List(vec!["docs/**".into()]));
    place
        .save(Layer::Local, "boundary.core.ignore", list)
        .expect("list");
    place
        .save(Layer::Project, "cache.reuse", text("whole"))
        .expect("word");
    let project = place.text(Layer::Project);
    let local = place.text(Layer::Local);
    assert!(local.contains("ignore = [\"docs/**\"]"), "{local}");
    assert!(project.contains("reuse = \"whole\""), "{project}");
    place
        .save(Layer::Project, "cache.reuse", text("false"))
        .expect("flag");
    assert!(place.text(Layer::Project).contains("reuse = false"));
}

#[test]
fn a_removal_drops_the_key_and_a_table_left_empty() {
    let place = Place::new(PROJECT);
    place.write(LOCAL_FILE, "[test]\nfail-fast = true\n");
    let saved = place.save(Layer::Local, "test.fail-fast", Change::Remove);
    let in_force = saved.expect("removed").in_force.expect("the project's");
    assert_eq!(in_force.origin, Origin::Layer(Layer::Project));
    assert_eq!(place.text(Layer::Local), "");
}

#[test]
fn several_keys_leave_the_machines_file_in_one_write_and_everything_else_stays() {
    let place = Place::new(PROJECT);
    let kept = "# mine\n[reserve]\n# why\nmemory = \"8GiB\"\n";
    let more = "cpu = \"50%\"\n\n[lint]\nparallel = false\n";
    place.write(GLOBAL_FILE, &format!("{kept}{more}"));
    let keys = ["reserve.cpu", "lint.parallel", "test.budget"].map(str::to_owned);
    assert!(unset(&place.options(), &keys).expect("unset").is_some());
    assert_eq!(place.text(Layer::Global), kept);
    assert_eq!(
        unset(&place.options(), &keys),
        Ok(None),
        "nothing is left to take out"
    );
    assert_eq!(place.text(Layer::Global), kept);
}

/// Each older name stands for the key of today, so a change to the key takes it out: a file that
/// says both is refused, and a removal that left it would change nothing.
#[test]
fn a_change_to_a_key_takes_out_the_older_name_that_the_file_holds() {
    for (held, key, to, now) in [
        (
            "[builds]\nram-budget = \"8GiB\"\n",
            "ram.budget",
            text("4GiB"),
            "[ram]\nbudget = \"4GiB\"\n",
        ),
        (
            "[retention]\nclean-old-builds = false\n",
            "retention.old-builds-after-days",
            Change::Set(Value::Number(3)),
            "[retention]\nold-builds-after-days = 3\n",
        ),
        (
            "[testing]\nbudget = \"5m\"\n",
            "test.budget",
            text("1m"),
            "[test]\nbudget = \"1m\"\n",
        ),
    ] {
        let place = Place::new(PROJECT);
        place.write(GLOBAL_FILE, held);
        let saved = place.save(Layer::Global, key, to).expect(key);
        assert!(saved.changed, "{key}");
        assert_eq!(place.text(Layer::Global), now);

        place.write(GLOBAL_FILE, held);
        let saved = place.save(Layer::Global, key, Change::Remove).expect(key);
        assert!(saved.changed, "{key}");
        assert_eq!(place.text(Layer::Global), "");

        place.write(GLOBAL_FILE, held);
        let unset = unset(&place.options(), &[key.to_owned()]).expect(key);
        assert!(unset.is_some(), "{key}");
        assert_eq!(place.text(Layer::Global), "");
    }
}

#[test]
fn a_key_the_file_may_not_hold_is_refused_and_nothing_is_written() {
    let place = Place::new(PROJECT);
    let global = place.save(Layer::Global, "boundary.core.paths", Change::Remove);
    assert!(
        global
            .expect_err("project only")
            .contains("project setting")
    );
    let project = place.save(Layer::Project, "reserve.cpu", text("50%"));
    assert!(project.expect_err("global only").contains("global"));
    let local = place.save(
        Layer::Local,
        "general.include",
        Change::Set(Value::List(Vec::new())),
    );
    assert!(local.is_err());
    let rule = place.save(Layer::Project, "rule", Change::Remove);
    assert!(rule.expect_err("a list of tables").contains("in the file"));
    assert_eq!(place.text(Layer::Project), GENERAL);
    assert_eq!(place.text(Layer::Local), "");
}

#[test]
fn a_change_fastgate_would_not_start_with_is_refused_in_the_loaders_words() {
    let place = Place::new(PROJECT);
    let saved = place.save(Layer::Local, "target.py.boundary", text("nowhere"));
    let why = saved.expect_err("no such boundary");
    assert!(
        why.contains("would not start") && why.contains("FG2047"),
        "{why}"
    );
    let word = place.save(Layer::Project, "test.parallel", text("many"));
    assert!(word.is_err());
    assert_eq!(place.text(Layer::Project), GENERAL);
}

#[test]
fn a_save_of_what_the_file_says_writes_nothing_and_comments_stay() {
    let place = Place::new(PROJECT);
    let same = place.save(
        Layer::Project,
        "test.fail-fast",
        Change::Set(Value::Flag(false)),
    );
    assert!(!same.expect("saved").changed);
    assert_eq!(place.text(Layer::Project), GENERAL);
    place
        .save(
            Layer::Project,
            "test.fail-fast",
            Change::Set(Value::Flag(true)),
        )
        .expect("saved");
    let project = place.text(Layer::Project);
    assert!(
        project.contains("# the tests\n[test]\nfail-fast = true\n"),
        "{project}"
    );
}

#[test]
fn a_key_another_file_of_the_project_sets_is_changed_there() {
    let place = Place::including_more();
    let saved = place.save(
        Layer::Project,
        "test.parallel",
        Change::Set(Value::Flag(true)),
    );
    let why = saved.expect_err("set in more.toml");
    assert!(
        why.contains("more.toml") && why.contains("change it there"),
        "{why}"
    );
}

#[test]
fn the_runs_listed_are_a_machine_setting_of_a_thousand_that_a_save_changes() {
    const KEY: &str = "retention.listed-runs";
    let place = Place::new(PROJECT);
    let listed = entry(&place.read(), KEY).clone();
    assert_eq!(listed.layers, [Layer::Global]);
    assert_eq!(listed.default.as_deref(), Some("1000"));
    let set = |n| place.save(Layer::Global, KEY, Change::Set(Value::Number(n)));
    let saved = set(2_500).expect("saved");
    assert_eq!(saved.in_force.map(|h| h.value), Some("2500".into()));
    assert_eq!(
        place.text(Layer::Global),
        "[retention]\nlisted-runs = 2500\n"
    );
    assert!(set(50).expect_err("too few").contains("out of range"));
    assert_eq!(
        place.text(Layer::Global),
        "[retention]\nlisted-runs = 2500\n"
    );
}

#[test]
fn the_old_builds_cleanup_is_offered_for_the_machine_alone() {
    let read = Place::new(PROJECT).read();
    for key in [
        "retention.old-builds-after-days",
        "retention.old-builds-keep",
    ] {
        assert_eq!(entry(&read, key).layers, [Layer::Global], "{key}");
    }
}
