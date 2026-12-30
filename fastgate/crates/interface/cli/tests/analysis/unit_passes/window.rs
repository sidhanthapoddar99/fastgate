//! A check whose scan window fails keeps no pass, even when the file that failed it is one no key
//! holds.

use super::Project;
use crate::common::busy::{Busy, piped, until_beside};
use crate::common::document;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

/// Checks `py` once, and expects FG9013 for the reason `cause` names.
#[track_caller]
fn refused(project: &Project, cause: &str) {
    let (doc, exit) = project.check("py");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
    let said = doc["diagnostics"][0]["cause"].as_str().unwrap_or_default();
    assert!(said.contains(cause), "{cause}: {doc}");
}

/// A temporary root entry invalidates the attempt. A changed input rules out a retry.
#[test]
fn a_folder_change_alone_gets_one_fresh_check_under_the_same_grant() {
    let project = Project::new();
    let touch = "echo data > ../scratch.txt && rm ../scratch.txt";
    let once = format!(
        "echo \"$FASTGATE_LEASE\" >> ../.git/grants\n\
         if [ ! -f ../.git/once ]; then touch ../.git/once; {touch}; fi\n"
    );
    project.write(".git/during", &once);
    let (doc, exit) = project.check("py");
    assert_eq!(exit, 0, "{doc}");
    let grants = fs::read_to_string(project.root().join(".git/grants")).unwrap();
    let lease = doc["lease"].as_str().unwrap();
    assert_eq!(grants.lines().collect::<Vec<_>>(), [lease, lease]);
    project.reused("py", "the second attempt was quiet");

    let noisy = Project::new();
    noisy.write(".git/during", touch);
    let (doc, exit) = noisy.check("py");
    assert_eq!(exit, 3, "{doc}");
    let error = &doc["diagnostics"][0];
    assert_eq!(error["code"], "FG9013", "{doc}");
    let why = error["cause"].as_str().unwrap();
    assert!(why.contains(noisy.root().to_str().unwrap()), "{why}");
    assert!(why.contains("writing"), "{why}");
    assert_eq!(noisy.checks("py"), 2);
    noisy.write(".git/during", "true\n");
    noisy.settled("py", "neither uncertain attempt saved a pass");

    let edited = Project::new();
    let restore = "echo 'a = 3' > a.py; cat a.py > ../.git/read-it; echo 'a = 2' > a.py";
    edited.write(".git/during", &format!("{touch}\n{restore}\n"));
    refused(&edited, "changed");
    assert_eq!(edited.checks("py"), 1);
    assert_eq!(
        fs::read(edited.root().join(".git/read-it")).unwrap(),
        b"a = 3\n"
    );
    edited.write(".git/during", "true\n");
    edited.settled("py", "a restored input left no pass");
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
        let project = Project::with_ty();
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
    until_beside(&mut late, "the check began", || {
        project.root().join(".git/ready").is_file()
    });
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

/// Lets `ts`, which has a pass, fail while `during` runs. Then `back` makes everything as it was when
/// that check began, and the failure must have ended the pass.
#[track_caller]
fn fails_meanwhile(project: &Project, during: &str, back: impl FnOnce()) {
    // The index counts its own age in whole seconds.
    std::thread::sleep(Duration::from_millis(1_100));
    project.write(".git/fail", "");
    project.write(".git/during", during);
    let (doc, exit) = document(&project.run(&["typecheck", "ts", "--no-cache", "--json"]));
    assert_ne!(exit, 0, "{doc}");
    project.write(".git/during", "true\n");
    fs::remove_file(project.root().join(".git/fail")).expect("removed");
    back();
    project.settled("ts", during);
}

/// The key of a check holds the name of every file in the checkout. So a failure over one set of
/// files says nothing of the set that is there when it ends.
#[test]
fn a_check_that_fails_while_a_name_goes_or_comes_ends_its_pass() {
    let project = Project::new();
    let moves = |from: &str, to: &str| {
        let [from, to] = [from, to].map(|name| project.root().join(name));
        fs::rename(&from, &to).unwrap_or_else(|why| panic!("{why}: {from:?}"));
    };
    project.settled("ts", "the first check");
    let back = || project.write("notes.md", "one\n");
    fails_meanwhile(&project, "rm ../notes.md\n", back);
    let comes = "echo new > ../extra.md\n";
    fails_meanwhile(&project, comes, || moves("extra.md", ".git/new"));

    // Now the index holds the name from a time before, though it is not there when the check begins.
    project.write("extra.md", "old\n");
    project.settled("ts", "with the name");
    moves("extra.md", ".git/old");
    project.reused("ts", "without it again");
    fails_meanwhile(&project, comes, || moves("extra.md", ".git/newer"));

    // The file in the folder keeps the times it had elsewhere.
    project.write("moved/sub/input.md", "one\n");
    project.settled("ts", "with the folder");
    moves("moved", ".git/aside");
    project.reused("ts", "without the folder again");
    let comes = "mv ../.git/aside ../moved\n";
    fails_meanwhile(&project, comes, || moves("moved", ".git/away"));
}

/// The key of a check holds the content of its configs too. Git tells nothing of one that it ignores
/// or that lies outside the checkout, and one in another folder can have old times.
#[test]
fn a_check_that_fails_while_a_config_goes_or_is_swapped_ends_its_pass() {
    let project = Project::new();
    let base = "{\"compilerOptions\":{}}\n";
    let other = "{\"compilerOptions\":{\"strict\":true}}\n";
    project.write("web/tsconfig.json", "{\"extends\":\"../out/base.json\"}\n");
    project.write("out/base.json", base);
    project.write(".git/other/base.json", other);
    project.settled("ts", "the first check");
    let back = || {
        // Nothing is there, or a folder in the place of the file.
        let _ = fs::remove_dir(project.root().join("out/base.json"));
        project.write("out/base.json", base);
    };
    fails_meanwhile(&project, "rm ../out/base.json\n", back);
    // Nothing that is still there says that the folder went.
    fails_meanwhile(&project, "mv ../out ../.git/gone\n", back);
    let swap = "mv ../out ../.git/was; mv ../.git/other ../out\n";
    fails_meanwhile(&project, swap, back);
    let turn = "rm ../out/base.json; mkdir ../out/base.json\n";
    fails_meanwhile(&project, turn, back);

    // Nothing watches a folder outside the checkout.
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let [used, spare, was] = ["used", "spare", "was"].map(|name| outside.join(name));
    for (folder, text) in [(&used, base), (&spare, other)] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("base.json"), text).unwrap();
    }
    let config = format!("{{\"extends\":\"{}/base.json\"}}\n", used.display());
    project.write("web/tsconfig.json", &config);
    project.settled("ts", "with a config outside");
    let (from, to) = (used.display(), was.display());
    let swap = format!("mv '{from}' '{to}'; mv '{}' '{from}'\n", spare.display());
    fails_meanwhile(&project, &swap, || {
        fs::rename(&used, &spare).unwrap();
        fs::rename(&was, &used).unwrap();
    });
}
