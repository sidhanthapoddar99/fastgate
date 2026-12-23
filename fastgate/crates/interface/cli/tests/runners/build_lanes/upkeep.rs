//! A lane that other runs left in any state serves the next one, and a project has few lanes.

use super::{Lab, release, write};
use crate::common::conforms;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
}

#[test]
fn a_lane_heals_from_what_a_run_left_there() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    let build = lab.lanes().join("1/build");
    // A test leaves a closed folder, changes an outside crate and makes what Cargo does not.
    let leaves = format!(
        "use std::fs;\n#[test] fn leaves() {{\n\
         let build = std::path::Path::new({build:?});\n\
         fs::create_dir_all(build.join(\"tmp/left/deep\")).unwrap();\n\
         let closed = std::os::unix::fs::PermissionsExt::from_mode(0);\n\
         fs::set_permissions(build.join(\"tmp/left\"), closed).unwrap();\n\
         fs::create_dir_all(build.join(\"debug/deps\")).unwrap();\n\
         fs::create_dir_all(build.join(\"debug/examples/left\")).unwrap();\n\
         fs::write(build.join(\".future-incompat-report.json\"), \"\").unwrap();\n\
         for unit in fs::read_dir(build.join(\"debug/build/outside\")).unwrap() {{\n\
         let value = unit.unwrap().path().join(\"out/value\");\n\
         if value.exists() {{\n\
         let file = fs::File::create(value).unwrap();\n\
         std::io::Write::write_all(&mut &file, b\"1\").unwrap();\n\
         file.set_modified(std::time::UNIX_EPOCH).unwrap();\n}}\n}}\n}}\n"
    );
    let test = write(a, "app/tests/leaves.rs", &leaves);
    lab.run(a).built_in(1, 0);
    fs::remove_file(test).expect("the test");
    let left = [
        "tmp/left",
        "debug/deps",
        "debug/examples/left",
        ".future-incompat-report.json",
    ];
    assert!(left.iter().all(|name| build.join(name).exists()));
    lab.run(&b).built_in(1, 0);
    assert!(!left.iter().any(|name| build.join(name).exists()));
    assert_eq!(lab.outside_builds(), 2);
    // A build that failed leaves its files and no record, and Cargo does not clear the folder.
    for unit in fs::read_dir(build.join("debug/build/outside")).expect("units") {
        let unit = unit.expect("a unit").path();
        for file in fs::read_dir(unit.join("fingerprint")).expect("records") {
            let file = file.expect("a record").path();
            if file.extension().is_some_and(|kind| kind == "json") {
                fs::remove_file(file).expect("the record");
            }
        }
        write(&unit, "out/left", "");
    }
    let found = |name| {
        let units = fs::read_dir(build.join("debug/build/outside")).expect("units");
        let paths = units.map(|unit| unit.expect("a unit").path().join(name));
        paths.filter(|path| path.exists()).count()
    };
    assert!(found("out/left") > 1);
    lab.run(a).built_in(1, 0);
    assert_eq!((found("out/left"), lab.outside_builds()), (0, 3));
    // A power cut can leave a record empty.
    for (record, builds) in [("state.json", 4), ("key.json", 5), ("cold.json", 5)] {
        write(&lab.lanes().join("1"), record, "");
        lab.run(a).built_in(1, 0);
        assert_eq!(lab.outside_builds(), builds, "{record}");
    }
    assert!(lab.cold().1);
    // The reason names a lane that nobody can use.
    let lane = lab.lanes().join("1");
    mode(&lane, 0o500);
    let path = lane.join("state.json").display().to_string();
    lab.run(&b).built_outside(&path);
    mode(&lane, 0o700);
    lab.run(&b).built_in(1, 0);
}

#[test]
fn a_fifth_key_empties_the_lane_that_was_not_used_for_longest() {
    let Some(lab) = Lab::new() else { return };
    let root = lab.first();
    for (value, lane) in [(1, 1), (2, 2), (3, 3), (4, 4), (1, 1), (5, 2)] {
        let variable = format!("env.OUTSIDE_VALUE = '{value}'\n");
        write(root, ".cargo/config.toml", &variable);
        write(root, "app/want", &value.to_string());
        let report = lab.run(root);
        report.built_in(lane, 0);
        let name = &report.target()["build_placement_reason"];
        let name = name.as_str().expect("a reason");
        let fills = value > 1;
        assert_eq!(name.contains("another `OUTSIDE_VALUE`"), fills, "{name}");
    }
    assert_eq!(lab.numbers(), [1, 2, 3, 4]);
}

#[test]
fn a_crate_of_one_checkout_alone_stays_whole_in_its_turns() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    write(
        &b,
        "Cargo.toml",
        "workspace = { resolver = '3', members = ['app', 'more'] }\n",
    );
    let more = "package = { name = 'more', version = '0.1.0', edition = '2024' }\n";
    write(&b, "more/Cargo.toml", more);
    write(&b, "more/src/lib.rs", "");
    let app = fs::read_to_string(b.join("app/Cargo.toml")).expect("manifest");
    write(
        &b,
        "app/Cargo.toml",
        &(app + "dependencies.more.path = '../more'\n"),
    );
    lab.cargo(&b, &["metadata", "--format-version=1"]);
    lab.run(&b).built_in(1, 0);
    let more = lab.lanes().join("1/build/debug/build/more");
    let unit = fs::read_dir(&more).expect("units").flatten().next();
    let late = write(&unit.expect("a unit").path(), "out/late", "");
    lab.run(a).built_in(1, 0);
    assert!(late.exists());
    let state = fs::read(lab.lanes().join("1/state.json")).expect("the lane's record");
    let state: Value = serde_json::from_slice(&state).expect("JSON");
    assert!(state.to_string().contains("\"more\""));
}

#[test]
fn a_prune_removes_every_lane_but_the_held_one_and_tells_what_stayed() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.patience(Duration::from_millis(1));
    let holder = lab.hold(a);
    lab.run(&b).built_in(2, 0);
    // What a prune that was ended left, with a folder that its owner closed.
    let left = write(&lab.lanes(), ".removed-3-1/build/file", &"x".repeat(5000));
    mode(left.parent().expect("a folder"), 0o555);
    let status = lab.report(a, &["cache", "status"]);
    conforms(&lab.sample, &["cache", "status"], &status.doc);
    let project = &status.doc["projects"][0];
    let held = project["lanes"].as_array().expect("lanes");
    let held = held.iter().find(|lane| lane["lane"] == 1).expect("lane 1");
    assert_eq!(held["busy"], true);
    assert!(held["bytes"].as_u64() > Some(1 << 20), "{status:?}");
    let ago = fastgate_base::time::now_ms() - held["last_used_unix_ms"].as_u64().expect("time");
    assert!(ago < 600_000, "{status:?}");
    assert!(project["removed_lane_bytes"].as_u64() >= Some(5000));
    for words in [&["cache", "prune"][..], &["cache", "prune", "--apply"]] {
        assert_eq!(lab.numbers(), [1, 2]);
        let report = lab.report(a, words);
        conforms(&lab.sample, &words[..2], &report.doc);
        let project = &report.doc["projects"]["lanes"];
        let lanes = project["lanes"].as_array().expect("lanes");
        let numbers: Vec<&Value> = lanes.iter().map(|lane| &lane["lane"]).collect();
        assert_eq!((numbers, &project["busy"]), (vec![&json!(2)], &json!(true)));
    }
    assert_eq!(lab.numbers(), [1]);
    release(a, holder);
    let (lanes, prune) = (lab.lanes(), ["cache", "prune", "--apply"]);
    mode(&lanes, 0o500);
    let failed = lab.report(a, &prune);
    assert_ne!(failed.exit, 0, "{failed:?}");
    let path = lanes.join("1").display().to_string();
    assert!(failed.doc.to_string().contains(&path), "{failed:?}");
    mode(&lanes, 0o700);
    lab.report(a, &prune);
    assert_eq!(fs::read_dir(&lanes).expect("lanes").count(), 0);
}

#[test]
fn a_run_removes_the_lanes_that_no_run_took_for_a_month_but_the_held_one() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.patience(Duration::from_millis(1));
    let holder = lab.hold(a);
    lab.run(&b).built_in(2, 0);
    // What a removal that was cut short left.
    write(&lab.lanes(), ".removed-3-1/build/file", "");
    let last_used = |lane: u32, days: u64| {
        let lock = lab.lanes().join(lane.to_string()).join("lock");
        let lock = fs::File::options().append(true).open(lock).expect("lock");
        let then = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
        lock.set_modified(then).expect("a time");
    };
    let names = || {
        let names = fs::read_dir(lab.lanes()).expect("lanes").flatten();
        let mut names: Vec<_> = names.map(|name| name.file_name()).collect();
        names.sort();
        names
    };
    // Any run that starts a test does it, also one that builds nothing.
    let quick = || assert_eq!(lab.report(&b, &["run", "--no-cache", "quick"]).exit, 0);
    let a_day_later = || crate::common::looks::a_day_later(&lab.home().join("cache"));
    a_day_later();
    last_used(1, 32);
    last_used(2, 29);
    quick();
    assert_eq!(names(), ["1", "2"]);
    last_used(2, 32);
    quick();
    assert_eq!(names(), ["1", "2"], "a look was done today");
    a_day_later();
    quick();
    assert_eq!(names(), ["1", "2"], "one look alone removes nothing");
    a_day_later();
    quick();
    assert_eq!(names(), ["1"]);
    release(a, holder);
    a_day_later();
    quick();
    assert!(names().is_empty());
    lab.run(&b).built_in(1, 0);
}

#[test]
fn a_run_of_doctests_alone_fills_a_lane() {
    let Some(lab) = Lab::new() else { return };
    let config = crate::common::project_text(lab.first().join("fastgate.toml")).expect("config");
    let config = config.replace("\"app\"],", "\"app\"], doc = true,");
    write(
        lab.first(),
        "fastgate.toml",
        &crate::common::bounded(config),
    );
    lab.run(lab.first()).built_in(1, 0);
    assert!(lab.cold().1);
}
