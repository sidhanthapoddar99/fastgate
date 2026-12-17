//! A boundary's keys, its targets and the ignore list, each shown as the project's own value and
//! saved in the one file that holds it.

use super::{PROJECT, Place, entry, text};
use crate::config::catalogue::{Change, Layer, Origin, Value};
use crate::config::load::{FASTIGNORE, boundary_file};

const CORE: &str = "\
# the sources
paths = [
    \"src/**\",
    \"Cargo.toml\",
]

[target.py]
runner = \"pytest\" # the suite
";

const IGNORED: &str = "# notes\n*.md\n\n# output\nout/\n";

fn place() -> Place {
    let place = Place::new(PROJECT);
    std::fs::write(place.root.join(boundary_file::path_of("core")), CORE).expect("the boundary");
    std::fs::write(place.root.join(FASTIGNORE), IGNORED).expect("the ignore list");
    place
}

fn list(items: &[&str]) -> Change {
    Change::Set(Value::List(
        items.iter().map(|item| (*item).to_owned()).collect(),
    ))
}

fn core(place: &Place) -> String {
    std::fs::read_to_string(place.root.join(boundary_file::path_of("core"))).expect("the boundary")
}

#[test]
fn each_value_is_the_projects_own_and_names_its_file() {
    let read = place().read();
    assert!(read.problems.is_empty(), "{:?}", read.problems);
    for (key, file, value) in [
        ("boundary.core.paths", "boundaries/core.toml:2", "src/**"),
        ("target.py.runner", "boundaries/core.toml:8", "pytest"),
        // The lines as a person wrote them, not the globs they become.
        ("ignore", ".fastgate/.fastignore:1", "\"*.md\", \"out/\""),
    ] {
        let set = &entry(&read, key).set[0];
        assert_eq!(set.origin, Origin::Layer(Layer::Project), "{key}");
        assert!(set.file.contains(file), "{key}: {}", set.file);
        assert!(set.value.contains(value), "{key}: {}", set.value);
    }
}

#[test]
fn a_boundarys_key_is_saved_in_its_file_and_the_comments_stay() {
    let place = place();
    let project = place.text(Layer::Project);
    let saved = place.save(Layer::Project, "boundary.core.docs", text("include"));
    let saved = saved.expect("saved");
    assert!(
        saved.changed && saved.file.ends_with("core.toml"),
        "{saved:?}"
    );
    let now = core(&place);
    assert!(now.starts_with("# the sources\npaths = ["), "{now}");
    assert!(
        now.contains("]\ndocs = \"include\"\n\n[target.py]"),
        "{now}"
    );
    assert_eq!(place.text(Layer::Project), project);
    let saved = place.save(Layer::Project, "boundary.core.docs", Change::Remove);
    assert!(saved.expect("removed").changed);
    assert_eq!(core(&place), CORE);
}

#[test]
fn a_targets_key_is_saved_in_the_file_of_the_boundary_it_tests() {
    let place = place();
    let saved = place.save(Layer::Project, "target.py.timeout", text("5m"));
    assert!(saved.expect("saved").file.ends_with("core.toml"));
    assert!(core(&place).ends_with("# the suite\ntimeout = \"5m\"\n"));
    let new = place.save(Layer::Project, "target.new.runner", text("pytest"));
    let why = new.expect_err("no file says what it tests");
    assert!(
        why.contains("[target.new]") && why.contains(".fastgate/boundaries"),
        "{why}"
    );
}

#[test]
fn a_new_boundary_gets_a_file_and_the_ignore_list_too() {
    let place = Place::new(PROJECT);
    let saved = place.save(Layer::Project, "boundary.web.paths", list(&["web/**"]));
    assert!(saved.expect("saved").file.ends_with("boundaries/web.toml"));
    let saved = place.save(Layer::Project, "ignore", list(&["*.snap"]));
    assert!(saved.expect("saved").file.ends_with(".fastignore"));
    let read = place.read();
    assert!(read.problems.is_empty(), "{:?}", read.problems);
    assert_eq!(entry(&read, "boundary.web.paths").set.len(), 1);
    let ignored = std::fs::read_to_string(place.root.join(FASTIGNORE)).expect("the list");
    assert_eq!(ignored, "*.snap\n");
}

#[test]
fn the_ignore_list_keeps_its_comments_and_a_bad_line_is_refused() {
    let place = place();
    let saved = place.save(
        Layer::Project,
        "ignore",
        list(&["*.md", "out/", "!out/kept"]),
    );
    assert!(saved.expect("saved").changed);
    let now = || std::fs::read_to_string(place.root.join(FASTIGNORE)).expect("the list");
    let wanted = format!("{IGNORED}!out/kept\n");
    assert_eq!(now(), wanted);
    let bad = place.save(Layer::Project, "ignore", list(&["a\\"]));
    assert!(bad.expect_err("refused").contains("FG2054"));
    assert_eq!(now(), wanted);
}
