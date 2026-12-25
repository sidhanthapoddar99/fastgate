//! A save writes one key into the one file that holds it, and nothing that would not load.

use super::*;

/// The key, what to write, the file, and the text that stands in it afterwards.
#[test]
fn each_key_is_saved_in_its_own_file_and_the_rest_stays() {
    for (layer, key, change, file, says) in [
        (
            Layer::Project,
            "checks.limit",
            text("90s"),
            MAIN,
            "# the project\nchecks:\n  limit: 90s # each check\n",
        ),
        (
            Layer::Project,
            "api.unit.reads",
            list(&["docs/**", "tests/data/**"]),
            API,
            "      - docs/**  # the examples\n      - tests/data/**\n",
        ),
        (
            Layer::Project,
            "api.slow.when",
            text("change"),
            API,
            "    when: change\n",
        ),
        (
            Layer::Project,
            "api.lint",
            Change::Remove,
            API,
            "language: rust\n\ntest:",
        ),
        (
            Layer::Project,
            "languages.rust.profile.debug",
            text("0"),
            RUST,
            "build-type: project\n\nprofile:\n  debug: 0\n",
        ),
        (
            Layer::Local,
            "api.unit.case-limit",
            text("7s"),
            ".fastgate/local/boundaries/api.yaml",
            "test:\n  unit:\n    case-limit: 7s\n",
        ),
        (
            Layer::Local,
            "checks.reuse",
            text("false"),
            LOCAL,
            "checks:\n  reuse: false\n",
        ),
    ] {
        let place = Place::new();
        let saved = place.save(layer, key, change.clone());
        let saved = saved.unwrap_or_else(|why| panic!("{key}: {why}"));
        assert_eq!((saved.changed, saved.file), (true, place.root.join(file)));
        let now = place.text(file);
        assert!(now.contains(says), "{key}:\n{now}");
        let again = place.save(layer, key, change).expect("the same again");
        assert!(!again.changed, "{key}");
        assert_eq!(place.text(file), now, "{key}");
        for other in [MAIN, API, RUST].into_iter().filter(|other| *other != file) {
            assert_eq!(
                place.text(other),
                Place::new().text(other),
                "{key}: {other}"
            );
        }
    }
}

#[test]
fn the_machines_settings_go_into_the_homes_files() {
    let place = Place::new().at_home(HOME, "# mine\nreserve:\n  memory: 8GiB # why\n");
    let save = |key: &str, change: Change| {
        let saved = place.save(Layer::Global, key, change);
        saved.unwrap_or_else(|why| panic!("{key}: {why}"))
    };
    let cpu = save("reserve.cpu", text("8"));
    assert_eq!(cpu.in_force.map(|held| held.value).as_deref(), Some("8"));
    save("show-insights", Change::Set(Value::Flag(false)));
    save("retention.listed-runs", Change::Set(Value::Number(2_500)));
    // The project has a limit of its own, which wins over the machine's.
    let limit = save("checks.limit", text("9m")).in_force.expect("a limit");
    assert_eq!(limit.origin, Origin::Layer(Layer::Project));
    assert_eq!(
        place.home_text(HOME),
        "# mine\nreserve:\n  memory: 8GiB # why\n  cpu: 8\n\nshow-insights: false\n\nretention:\n  \
         listed-runs: 2500\n\nchecks:\n  limit: 9m\n"
    );
    save("languages.rust.share-builds", text("false"));
    assert_eq!(
        place.home_text("languages/rust.yaml"),
        "share-builds: false\n"
    );
    assert_eq!(place.read().problems, Vec::<String>::new());
}

/// Every value that a file sets, saved again as the view got it, leaves the file as it was.
#[test]
fn a_save_of_what_a_file_says_writes_nothing() {
    let place = Place::new();
    let mut saved = 0;
    for entry in &place.read().entries {
        let own = entry
            .set
            .iter()
            .filter(|held| held.origin == Origin::Layer(Layer::Project));
        for held in own.filter(|_| entry.kind != Kind::Other) {
            let value = serde_json::from_str(&held.value).expect("JSON");
            let value = match value {
                serde_json::Value::Bool(on) => Value::Flag(on),
                serde_json::Value::Array(items) => {
                    let items = items
                        .iter()
                        .map(|item| item.as_str().expect("a text").to_owned());
                    Value::List(items.collect())
                }
                serde_json::Value::String(text) => Value::Text(text),
                other => Value::Text(other.to_string()),
            };
            let again = place.save(Layer::Project, &entry.key, Change::Set(value));
            assert_eq!(again.map(|saved| saved.changed), Ok(false), "{}", entry.key);
            saved += 1;
        }
    }
    assert!(saved >= 9, "{saved}");
}

#[test]
fn a_removal_brings_the_value_below_back_and_leaves_no_empty_file_text() {
    let place = Place::new().put(LOCAL, "checks:\n  limit: 1m\n");
    let saved = place.save(Layer::Local, "checks.limit", Change::Remove);
    let in_force = saved.expect("removed").in_force.expect("the project's");
    assert_eq!(in_force.origin, Origin::Layer(Layer::Project));
    assert_eq!(place.text(LOCAL), "");
}

#[test]
fn several_keys_leave_the_homes_files_at_once_and_everything_else_stays() {
    let kept = "# mine\nreserve:\n  # why\n  memory: 8GiB\n";
    let place = Place::new()
        .at_home(
            HOME,
            &format!("{kept}  cpu: 50%\n\nchecks:\n  parallel: false\n"),
        )
        .at_home("languages/rust.yaml", "share-builds: false\n");
    let keys = [
        "reserve.cpu",
        "checks.parallel",
        "checks.limit",
        "languages.rust.share-builds",
    ];
    let keys = keys.map(str::to_owned);
    let files = unset(&place.options(), &keys).expect("unset");
    let home = |name: &str| place.home.join(name);
    assert_eq!(files, [home(HOME), home("languages/rust.yaml")]);
    assert_eq!(place.home_text(HOME), kept);
    assert_eq!(unset(&place.options(), &keys), Ok(Vec::new()));
}

#[test]
fn what_the_file_may_not_hold_or_the_loader_refuses_is_not_written() {
    let place = Place::new();
    for (layer, key, change, why) in [
        (
            Layer::Global,
            "api.paths",
            Change::Remove,
            "project setting",
        ),
        (Layer::Project, "reserve.cpu", text("50%"), "whole machine"),
        (Layer::Project, "checks.limitt", text("5m"), "no setting"),
        (Layer::Project, "web.limit", text("5m"), "no setting"),
        (Layer::Project, "api.unit", Change::Remove, "in the file"),
        (
            Layer::Project,
            "vulnerabilities.accept",
            Change::Remove,
            "in the file",
        ),
        (
            Layer::Project,
            "checks.parallel",
            text("many"),
            "it takes `true` or `false`, not",
        ),
        (
            Layer::Project,
            "api.uses",
            list(&["nowhere"]),
            "would not start",
        ),
        (
            Layer::Project,
            "checks.limit",
            text("soon"),
            "would not start",
        ),
    ] {
        let refused = place.save(layer, key, change).expect_err(key);
        assert!(refused.contains(why), "{key}: {refused}");
    }
    for file in [MAIN, API, RUST] {
        assert_eq!(place.text(file), Place::new().text(file));
    }
}

#[test]
fn a_place_that_only_a_person_can_change_is_named_with_its_line() {
    let folded = "checks:\n  limit: >-\n    5m\n";
    let place = Place::new().put(MAIN, folded);
    let refused = place.save(Layer::Project, "checks.limit", text("6m"));
    let why = refused.expect_err("several lines");
    assert!(
        why.contains("fastgate.yaml was not changed") && why.contains("line 2"),
        "{why}"
    );
    assert_eq!(place.text(MAIN), folded);
}

/// The settings of an older fastgate would not be read any more beside a new file.
#[test]
fn a_home_that_has_only_the_old_file_gets_no_new_one() {
    let old = fastgate_base::config_files::OLD_MAIN;
    let place = Place::new().at_home(old, "[reserve]\ncpu = \"50%\"\n");
    let refused = place.save(Layer::Global, "reserve.memory", text("8GiB"));
    let why = refused.expect_err("it waits for the migration");
    assert!(why.contains("fastgate config migrate --global"), "{why}");
    assert!(!place.home.join(HOME).exists());
}
