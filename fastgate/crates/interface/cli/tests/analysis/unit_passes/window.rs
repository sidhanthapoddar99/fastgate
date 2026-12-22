//! A check whose scan window fails keeps no pass, even when the file that failed it is one no key
//! holds.

use super::Project;
use crate::common::busy::{Busy, piped};
use crate::common::document;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

/// Checks `py` once, and expects FG9013 for the reason `cause` names.
#[track_caller]
fn refused(project: &Project, cause: &str) {
    let (doc, exit) = project.check("py");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
    let said = doc["diagnostics"][0]["cause"].as_str().unwrap_or_default();
    assert!(said.contains(cause), "{cause}: {doc}");
}

#[test]
fn a_check_that_ends_fg9013_leaves_no_pass_for_the_next_one() {
    let project = Project::new();
    // Git ignores `out/`, and the tool never says it read it, so no key holds the file.
    project.write("out/log", "one\n");
    project.write(".git/during", "echo two > ../out/log\n");
    refused(&project, "changed");
    project.write(".git/during", "true\n");
    project.settled("py", "the window failed");

    let log = project.root().join("out/log");
    fs::set_permissions(&log, fs::Permissions::from_mode(0o000)).unwrap();
    project.write("app/a.py", "a = 3\n");
    refused(&project, "permission denied");
    fs::set_permissions(&log, fs::Permissions::from_mode(0o644)).unwrap();
    project.settled("py", "the window could not be read");
}

/// A unit watches only the files it names. A tracked file that no unit names, edited while one
/// runs, still stops the verdict, and that check keeps no pass.
#[test]
fn a_tracked_file_outside_every_unit_that_changes_while_one_runs_stops_the_verdict() {
    let project = Project::new();
    project.write(".git/during", "echo two >> ../notes.md\n");
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
    project.write(".git/during", "true\n");
    project.settled("ts", "a file outside every unit changed during the check");
}

#[test]
fn a_tracked_incidental_file_can_change_under_fastignore() {
    let project = Project::new();
    project.write(".fastignore", "/src/lib.rs\n");
    crate::common::git(project.root(), &["add", ".fastignore"]);
    crate::common::git(
        project.root(),
        &["commit", "-qm", "exclude generated source"],
    );
    project.write(".git/during", "echo two >> ../src/lib.rs\n");
    project.settled("py", "the generated file is outside the unit");
    assert!(
        fs::read_to_string(project.root().join("src/lib.rs"))
            .unwrap()
            .contains("two")
    );
}

/// Another checkout's package install links the same file into its own folder. That moves the
/// file's change time and nothing else, so the verdict stands.
#[test]
fn a_file_linked_into_another_checkout_while_a_check_runs_leaves_the_verdict() {
    let project = Project::new();
    let other = tempfile::tempdir().unwrap();
    project.write("out/index.d.ts", "one\n");
    let link = format!("ln ../out/index.d.ts '{}/copy'\n", other.path().display());
    project.write(".git/during", &link);
    let (doc, exit) = project.check("py");
    assert_eq!(exit, 0, "{doc}");
    assert!(other.path().join("copy").exists(), "the tool made the link");

    // An edit in place through the other name reaches this checkout's file too.
    project.write("app/a.py", "a = 4\n");
    let edit = format!("echo two > '{}/copy'\n", other.path().display());
    project.write(".git/during", &edit);
    refused(&project, "index.d.ts");
}

/// A unit's own source is no package file, so any moved stamp on it still stops the verdict.
#[test]
fn a_source_of_the_unit_linked_elsewhere_while_it_runs_still_stops_the_verdict() {
    let project = Project::new();
    let other = tempfile::tempdir().unwrap();
    let link = format!("ln a.py '{}/copy'\n", other.path().display());
    project.write(".git/during", &link);
    refused(&project, "changed");
    assert!(other.path().join("copy").exists(), "the tool made the link");
}

/// ty names a search root outside the project only once it has run, so nothing observed that root
/// before. An install that links a file there and swaps the package above it stops the verdict.
#[test]
fn a_package_swapped_above_a_root_reported_after_the_run_stops_the_verdict() {
    for swapped in [true, false] {
        let project = Project::new();
        let (dir, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let copy = other.path().join("copy");
        let store = dir.path().canonicalize().unwrap().join("store");
        for (package, text) in [("current", "one\n"), ("next", "two\n")] {
            fs::create_dir_all(store.join(package).join("lib")).unwrap();
            fs::write(store.join(package).join("lib/dep.py"), text).unwrap();
        }
        let linked = if swapped { "next" } else { "current" };
        let mut during = format!(
            "cd '{}'
ln {linked}/lib/dep.py '{}'
",
            store.display(),
            copy.display()
        );
        if swapped {
            during += "mv current retired\nmv next current\n";
        }
        project.write(".git/during", &during);
        let root = store.join("current/lib");
        project.write(".git/read", &root.display().to_string());
        let (doc, exit) = project.check("ty");
        assert!(copy.exists(), "the tool made the link");
        if !swapped {
            assert_eq!(exit, 0, "{doc}");
            continue;
        }
        assert_eq!(exit, 3, "{doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
        assert!(
            doc["diagnostics"][0].to_string().contains("dep.py"),
            "{doc}"
        );
    }
}

/// Both checks found no pass. The green one began and ended while the red one still worked, and the
/// red one has the last word on the files.
#[test]
fn a_check_that_fails_ends_the_pass_that_another_one_stored_meanwhile() {
    let mut project = Project::new();
    let (name, value) = crate::common::FIXED_QUEUE;
    project.env.push((name, value.into()));
    // A check takes every free thread, so another run keeps some for the second one.
    let busy = Busy::holding(&project.sample, "4", &[crate::common::FIXED_QUEUE]);
    let wait = ": > ../.git/ready; while [ ! -e ../.git/release ]; do sleep 0.05; done\n";
    project.write(".git/during", wait);
    let mut command = project.sample.kept_command();
    command.envs(project.env.iter().map(|(name, value)| (name, value)));
    command.args(["typecheck", "ts", "--json"]);
    let mut late = piped(&mut command);
    let until = Instant::now() + Duration::from_secs(60);
    while !project.root().join(".git/ready").is_file() {
        let running = late.try_wait().expect("its state").is_none();
        assert!(running && Instant::now() < until, "the check never began");
        std::thread::sleep(Duration::from_millis(10));
    }
    busy.free();
    project.write(".git/during", "true\n");
    project.fresh("ts", "beside the check that fails");
    for mark in ["fail", "release"] {
        project.write(&format!(".git/{mark}"), "");
    }
    let (doc, exit) = document(&late.wait_with_output().expect("its end"));
    assert_eq!(exit, 1, "{doc}");
    fs::remove_file(project.root().join(".git/fail")).expect("removed");
    project.settled("ts", "a check that began before that pass failed after it");
}

/// The check was drawn to test its stored pass and found nothing out, so nobody vouches for that
/// pass any more.
#[test]
fn a_drawn_check_that_gives_no_verdict_ends_the_pass_it_was_to_test() {
    let mut project = Project::new();
    let marks = tempfile::tempdir().expect("a folder");
    let draw = marks.path().join("draw");
    project.env.push(("FG_TEST_DRAW_SAMPLES", draw.clone()));
    project.settled("ts", "no check is drawn");
    fs::write(&draw, "").expect("drawn");
    project.write(".git/during", "echo two >> ../notes.md\n");
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 3, "{doc}");
    fs::remove_file(&draw).expect("removed");
    project.write(".git/during", "true\n");
    project.write("notes.md", "one\n");
    project.settled("ts", "the drawn check gave no verdict");
}

/// The program is gone when the check ends, so nothing can key the check any more. It failed all
/// the same.
#[test]
fn a_check_that_loses_its_program_and_fails_ends_its_pass() {
    let project = Project::new();
    let fails = |units: &[&str]| {
        let loses = "test -e tsc && mv tsc ../.git/tsc && : > ../.git/fail\n";
        project.write(".git/during", loses);
        let words = [&["typecheck"], units, &["--no-cache", "--json"]].concat();
        let (doc, exit) = document(&project.run(&words));
        assert_ne!(exit, 0, "{doc}");
        let (gone, there) = (".git/tsc", "web/tsc");
        let back = fs::rename(project.root().join(gone), project.root().join(there));
        back.unwrap_or_else(|why| panic!("{why}, {units:?}: {doc}"));
        fs::remove_file(project.root().join(".git/fail")).expect("removed");
        project.write(".git/during", "true\n");
    };
    project.settled("ts", "the first check");
    // Alone nothing is left that can be keyed, and with the others something is.
    for units in [&["ts"][..], &[]] {
        fails(units);
        project.settled("ts", "it lost its program and failed");
    }
}

/// Warms `ts` in a project of its own, then lets it fail while `during` changes the file or folder
/// `name`, which is as before when the next check begins. With `known` the index holds `name` from a
/// time before, though it was not there when the failed check began.
#[track_caller]
fn fails_meanwhile(during: &str, name: &str, known: bool) {
    let project = Project::new();
    let (at, aside) = (project.root().join(name), project.root().join(".git/aside"));
    let base = "{\"compilerOptions\":{}}\n";
    project.write("web/tsconfig.json", "{\"extends\":\"../out/base.json\"}\n");
    project.write("out/base.json", base);
    project.write("moved/sub/input.md", "one\n");
    let other = "{\"compilerOptions\":{\"strict\":true}}\n";
    project.write(".git/other/base.json", other);
    if known {
        if name == "extra.md" {
            project.write(name, "old\n");
        }
        project.settled("ts", "with the name");
        fs::rename(&at, &aside).expect("away");
    }
    project.settled("ts", "the check before the failure");
    // The index counts its own age in whole seconds.
    std::thread::sleep(Duration::from_millis(1_100));
    project.write(".git/fail", "");
    project.write(".git/during", during);
    let (doc, exit) = document(&project.run(&["typecheck", "ts", "--no-cache", "--json"]));
    assert_ne!(exit, 0, "{doc}");
    project.write(".git/during", "true\n");
    fs::remove_file(project.root().join(".git/fail")).expect("removed");
    match name {
        "notes.md" => project.write(name, "one\n"),
        "out/base.json" => {
            // Nothing is there, or a folder in the place of the file.
            let _ = fs::remove_dir(&at);
            project.write(name, base);
        }
        _ => fs::rename(&at, project.root().join(".git/away")).expect("the check made it"),
    }
    project.settled("ts", during);
}

/// The key of a check holds the name of every file in the checkout, and the content of its configs.
/// So a failure over one set of files says nothing of the set that is there when it ends.
#[test]
fn a_check_that_fails_while_a_file_goes_ends_its_pass() {
    fails_meanwhile("rm ../notes.md\n", "notes.md", false);
}

#[test]
fn a_check_that_fails_while_a_file_comes_ends_its_pass() {
    fails_meanwhile("echo new > ../extra.md\n", "extra.md", false);
}

#[test]
fn a_check_that_fails_while_a_file_comes_back_ends_its_pass() {
    fails_meanwhile("echo new > ../extra.md\n", "extra.md", true);
}

/// The file in the folder keeps the times it had elsewhere.
#[test]
fn a_check_that_fails_while_a_folder_is_moved_in_ends_its_pass() {
    fails_meanwhile("mv ../.git/aside ../moved\n", "moved", true);
}

/// Git ignores the file, and the check reads it as a config.
#[test]
fn a_check_that_fails_while_an_ignored_config_goes_ends_its_pass() {
    fails_meanwhile("rm ../out/base.json\n", "out/base.json", false);
}

/// Nothing that is still there says that the folder went.
#[test]
fn a_check_that_fails_while_the_folder_of_an_ignored_config_goes_ends_its_pass() {
    fails_meanwhile("mv ../out ../.git/gone\n", "out/base.json", false);
}

/// The other file has old times too, and Git tells of neither.
#[test]
fn a_check_that_fails_while_the_folder_of_an_ignored_config_is_swapped_ends_its_pass() {
    let swap = "mv ../out ../.git/was; mv ../.git/other ../out\n";
    fails_meanwhile(swap, "out/base.json", false);
}

#[test]
fn a_check_that_fails_while_an_ignored_config_becomes_a_folder_ends_its_pass() {
    let turn = "rm ../out/base.json; mkdir ../out/base.json\n";
    fails_meanwhile(turn, "out/base.json", false);
}

/// Nothing watches a folder outside the checkout, and the file in the other one has old times.
#[test]
fn a_check_that_fails_while_the_folder_of_an_outside_config_is_swapped_ends_its_pass() {
    let project = Project::new();
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let [used, other, was] = ["used", "other", "was"].map(|name| outside.join(name));
    for (folder, strict) in [(&used, false), (&other, true)] {
        let options = format!("{{\"compilerOptions\":{{\"strict\":{strict}}}}}\n");
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("base.json"), options).unwrap();
    }
    let config = format!("{{\"extends\":\"{}/base.json\"}}\n", used.display());
    project.write("web/tsconfig.json", &config);
    project.settled("ts", "the check before the failure");
    std::thread::sleep(Duration::from_millis(1_100));
    let (from, to) = (used.display(), was.display());
    let swap = format!("mv '{from}' '{to}'; mv '{}' '{from}'\n", other.display());
    project.write(".git/fail", "");
    project.write(".git/during", &swap);
    let (doc, exit) = document(&project.run(&["typecheck", "ts", "--no-cache", "--json"]));
    assert_ne!(exit, 0, "{doc}");
    assert!(was.is_dir(), "the check swapped the folders: {doc}");
    project.write(".git/during", "true\n");
    fs::remove_file(project.root().join(".git/fail")).expect("removed");
    fs::rename(&used, &other).unwrap();
    fs::rename(&was, &used).unwrap();
    project.settled("ts", "the check failed over the other folder");
}
