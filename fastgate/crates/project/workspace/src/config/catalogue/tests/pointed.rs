//! A boundary's keys that `fastgate.toml` points at its settings file: shown as the project's own
//! values, and saved in that file, never beside it in the TOML.

use super::{Place, entry, text};
use crate::config::catalogue::{Change, Layer, Origin, Value};
use crate::config::load::settings_file::{FILE_NAME, FOLDER, HEADER};

const PROJECT: &str = "\
[boundaries]
docs = \"exclude\"

[boundary.core]
paths = \"fastgate.file\"
ignore = ['src/gen/**']
docs = \"fastgate.settings\"

[target.py]
boundary = 'core'
runner = 'pytest'
";

/// The settings file's lists and settings, after the header.
const SETTINGS: &str = "\
[paths]
# the sources
src/**
Cargo.toml

[settings]
docs = include
";

fn pointed() -> Place {
    let place = Place::new(PROJECT);
    let folder = place.root.join(FOLDER).join("core");
    std::fs::create_dir_all(&folder).expect("the boundary's folder");
    std::fs::write(folder.join(FILE_NAME), format!("{HEADER}{SETTINGS}")).expect("settings");
    place
}

fn settings(place: &Place) -> String {
    let file = place.root.join(FOLDER).join("core").join(FILE_NAME);
    std::fs::read_to_string(file).expect("the settings file")
}

#[test]
fn a_pointed_list_and_setting_are_the_projects_own_values_from_the_settings_file() {
    let place = pointed();
    let catalogue = place.read();
    assert!(catalogue.problems.is_empty(), "{:?}", catalogue.problems);
    let paths = &entry(&catalogue, "boundary.core.paths").set[0];
    assert_eq!(paths.origin, Origin::Layer(Layer::Project));
    assert!(
        paths.file.contains(".fastgate/boundaries/core/settings:"),
        "{paths:?}"
    );
    // The lines as written, never the word that points at them.
    assert!(paths.value.contains("src/**") && paths.value.contains("Cargo.toml"));
    assert!(!paths.value.contains("fastgate.file"), "{paths:?}");
    let docs = &entry(&catalogue, "boundary.core.docs").set[0];
    assert_eq!(docs.origin, Origin::Layer(Layer::Project));
    assert!(docs.value.contains("include"), "{docs:?}");
    let every = entry(&catalogue, "boundaries.docs");
    assert_eq!(every.group, "boundaries");
    assert_eq!(every.layers, [Layer::Project]);
}

#[test]
fn a_pointed_list_rewrites_only_its_section_and_keeps_the_comments() {
    let place = pointed();
    let toml = place.text(Layer::Project);
    let items = ["src/**", "Cargo.toml", "build.rs"]
        .map(str::to_owned)
        .to_vec();
    let saved = place.save(
        Layer::Project,
        "boundary.core.paths",
        Change::Set(Value::List(items)),
    );
    let saved = saved.expect("saved");
    assert!(
        saved.changed && saved.file.ends_with("core/settings"),
        "{saved:?}"
    );
    let now = settings(&place);
    assert!(now.starts_with(HEADER), "{now}");
    assert!(
        now.contains("# the sources\nsrc/**\nCargo.toml\nbuild.rs\n"),
        "{now}"
    );
    assert!(now.contains("[settings]\ndocs = include\n"), "{now}");
    assert_eq!(
        place.text(Layer::Project),
        toml,
        "the TOML keeps its pointer"
    );
}

#[test]
fn a_pointed_setting_changes_its_line_in_settings() {
    let place = pointed();
    let saved = place.save(Layer::Project, "boundary.core.docs", text("exclude"));
    assert!(saved.expect("saved").changed);
    let now = settings(&place);
    assert!(now.contains("[settings]\ndocs = \"exclude\"\n"), "{now}");
    assert!(
        place
            .text(Layer::Project)
            .contains("docs = \"fastgate.settings\"")
    );
}

#[test]
fn removing_a_pointed_key_removes_its_line_and_its_pointer() {
    let place = pointed();
    let saved = place.save(Layer::Project, "boundary.core.docs", Change::Remove);
    assert!(saved.expect("saved").changed);
    // The header's words name the section; no section line is left.
    assert!(
        !settings(&place).lines().any(|l| l.trim() == "[settings]"),
        "{}",
        settings(&place)
    );
    assert!(!place.text(Layer::Project).contains("fastgate.settings"));
    let catalogue = place.read();
    assert!(catalogue.problems.is_empty(), "{:?}", catalogue.problems);
}

#[test]
fn a_local_value_of_a_pointed_key_is_refused_and_nothing_is_written() {
    let place = pointed();
    let before = settings(&place);
    let refused = place.save(Layer::Local, "boundary.core.docs", text("include"));
    assert!(refused.expect_err("refused").contains("Project page"));
    assert_eq!(settings(&place), before);
    assert_eq!(place.text(Layer::Local), "");
}

#[test]
fn a_key_the_toml_sets_itself_is_saved_in_the_toml() {
    let place = pointed();
    let before = settings(&place);
    let items = ["src/gen/**", "out/**"].map(str::to_owned).to_vec();
    let saved = place.save(
        Layer::Project,
        "boundary.core.ignore",
        Change::Set(Value::List(items)),
    );
    assert!(saved.expect("saved").file.ends_with("fastgate.toml"));
    assert!(place.text(Layer::Project).contains("\"out/**\""));
    assert_eq!(settings(&place), before);
}
