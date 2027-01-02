//! What a folder on the search path does to a pass: one that changes no lookup costs none, and a
//! reason names the one that does.

use super::*;
use crate::common::{conforms, target};
use std::path::PathBuf;

/// A check whose command names `bash`, and the folder outside the project that its tests change.
fn demo() -> (Fixture, tempfile::TempDir) {
    let f = Fixture::without_config();
    f.write("demo/test.sh", "echo ran >> .git/executions\n");
    f.configure(
        "paths: [demo/**]\ncustom: { t: { type: test, run: [bash, demo/test.sh], reads: [demo/**] } }\n",
    );
    f.commit_inputs();
    (f, tempfile::tempdir().unwrap())
}

fn folder(beside: &tempfile::TempDir, name: &str) -> PathBuf {
    let folder = fastgate_base::path::canonical(beside.path())
        .unwrap()
        .join(name);
    fs::create_dir(&folder).unwrap();
    folder
}

fn search(f: &mut Fixture, folders: &[&Path]) {
    f.search = std::env::join_paths(folders).unwrap();
}

/// Runs the check, which has to run again, and returns what it says of its pass.
#[track_caller]
fn ran_again(f: &Fixture) -> Value {
    let before = f.count();
    let report = f.run("one");
    assert_eq!(f.count(), before + 1, "{report}");
    conforms(&f.sample, &["run"], &report);
    target(&report, CHECK)["cache"].clone()
}

const SYSTEM: &str = "/usr/bin";

fn write_bash(folder: &Path) {
    write_script(
        &folder.join("bash"),
        "#!/bin/sh\nexec /usr/bin/bash \"$@\"\n",
    );
}

#[test]
fn a_folder_that_changes_no_lookup_costs_no_pass_wherever_it_stands() {
    let (mut f, beside) = demo();
    let system = Path::new(SYSTEM);
    search(&mut f, &[system]);
    f.prime();
    let empty = folder(&beside, "empty");
    fs::create_dir(empty.join("only-a-folder")).unwrap();
    let again = beside.path().join("again");
    std::os::unix::fs::symlink(system, &again).unwrap();
    for folders in [
        &[&empty, system][..],
        &[system, &empty],
        &[system, &again],
        &[system],
    ] {
        search(&mut f, folders);
        f.assert_reused();
    }
}

#[test]
fn a_folder_with_another_program_in_front_ends_the_pass_and_is_named() {
    let (mut f, beside) = demo();
    let system = Path::new(SYSTEM);
    search(&mut f, &[system]);
    f.prime();
    let other = folder(&beside, "other");
    write_bash(&other);
    search(&mut f, &[&other, system]);
    let note = ran_again(&f);
    assert_eq!(note["changed"], serde_json::json!(["environment", "tools"]));
    let tool = &note["changed_tool"];
    assert_eq!(tool["name"], "bash", "{note}");
    assert_eq!(tool["moved"], true);
    assert_eq!(tool["before"], "…/bin/bash");
    assert_eq!(tool["after"], "…/other/bash");
    let named = serde_json::json!({ "added": [other.display().to_string()] });
    assert_eq!(note["changed_search_path"], named, "{note}");
    let says = format!(
        "; environment variables changed: PATH; in PATH added `{}`)",
        other.display()
    );
    assert!(note["why"].as_str().unwrap().contains(&says), "{note}");
    let out = f.invoke(&["why", CHECK], "one");
    assert!(
        stdout(&out).contains("program changed: `bash`"),
        "{}",
        stdout(&out)
    );
    f.assert_reused();

    // The old search path finds the old pass, and `why` still says what changed since.
    search(&mut f, &[system]);
    let report = f.assert_reused();
    conforms(&f.sample, &["run"], &report);
    let out = f.invoke(&["why", CHECK], "one");
    let said = format!("\n  in PATH removed `{}`\n", other.display());
    assert!(stdout(&out).contains(&said), "{}", stdout(&out));
}

/// A virtual environment of Python is such a folder: its `python` links to the system's, and finds
/// other packages because it starts from there. The check's command doesn't tell that it starts one.
#[test]
fn a_folder_of_links_to_the_same_programs_still_ends_the_pass() {
    let (mut f, beside) = demo();
    let system = Path::new(SYSTEM);
    search(&mut f, &[system]);
    f.prime();
    let links = folder(&beside, "links");
    std::os::unix::fs::symlink("/usr/bin/sort", links.join("sort")).unwrap();
    search(&mut f, &[&links, system]);
    ran_again(&f);
}

#[test]
fn a_program_that_appears_in_a_folder_that_did_not_count_ends_the_pass() {
    let (mut f, beside) = demo();
    let empty = folder(&beside, "empty");
    search(&mut f, &[&empty, Path::new(SYSTEM)]);
    f.prime();
    // The check does not name this one, so only the folder can tell of it.
    write_script(&empty.join("helper"), "#!/bin/sh\n");
    let note = ran_again(&f);
    assert_eq!(note["changed"], serde_json::json!(["environment"]));
    let out = f.invoke(&["why", CHECK], "one");
    assert!(
        stdout(&out).contains("no known program changed"),
        "{}",
        stdout(&out)
    );
    f.assert_reused();
    write_bash(&empty);
    let note = ran_again(&f);
    assert_eq!(note["changed"], serde_json::json!(["tools"]), "{note}");
}

#[test]
fn the_order_of_folders_with_programs_counts_and_the_moved_one_is_named() {
    let (mut f, beside) = demo();
    let (one, two) = (folder(&beside, "one"), folder(&beside, "two"));
    for own in [&one, &two] {
        write_script(&own.join("helper"), "#!/bin/sh\n");
    }
    let system = Path::new(SYSTEM);
    search(&mut f, &[&one, &two, system]);
    f.prime();
    search(&mut f, &[&one, system, &two]);
    let note = ran_again(&f);
    assert_eq!(note["changed"], serde_json::json!(["environment"]));
    let moved = &note["changed_search_path"]["moved"];
    assert_eq!(moved.as_array().map(Vec::len), Some(1), "{note}");
    assert!(note["why"].as_str().unwrap().contains("; in PATH moved `"));
}

#[test]
fn a_removed_shell_folder_is_absent_from_both_the_check_and_its_pass() {
    let (mut f, beside) = demo();
    let bin = folder(&beside, "tools");
    write_script(&bin.join("bash"), "#!/bin/sh\nexit 9\n");
    let project = format!("checks: {{ path: {{ remove: ['{}'] }} }}\n", bin.display());
    let suite = "paths: [demo/**]\ncustom: { t: { type: test, run: [bash, demo/test.sh], reads: [demo/**] } }\n";
    f.settings(&project, suite);
    search(&mut f, &[&bin, Path::new(SYSTEM)]);
    f.prime();
    search(&mut f, &[Path::new(SYSTEM)]);
    f.assert_reused();
}

#[test]
fn an_explicit_path_still_selects_and_keys_the_program_in_a_removed_folder() {
    let (mut f, beside) = demo();
    let bin = folder(&beside, "tools");
    write_script(&bin.join("other"), "#!/bin/sh\nexit 0\n");
    let at = bin.display();
    let project = format!("checks: {{ path: {{ remove: ['{at}'] }} }}\n");
    let suite = format!(
        "paths: [demo/**]\ncustom:\n  t:\n    type: test\n    run: [bash, demo/test.sh]\n    reads: [demo/**]\n    env: {{ PATH: '{at}:{SYSTEM}' }}\n"
    );
    f.settings(&project, &suite);
    search(&mut f, &[Path::new(SYSTEM)]);
    f.prime();
    write_bash(&bin);
    let note = ran_again(&f);
    assert_eq!(note["changed"], serde_json::json!(["tools"]), "{note}");
    f.assert_reused();
}

#[test]
fn a_path_restart_keeps_the_target_arguments_and_exit_code() {
    let (mut f, beside) = demo();
    let bin = folder(&beside, "extra tools");
    write_script(&bin.join("bash"), "#!/bin/sh\nexit 0\n");
    let project = format!("checks: {{ path: {{ remove: ['{}/'] }} }}\n", bin.display());
    let suite = "paths: [demo/**]\ncustom:\n  \
                 t: { type: test, run: [bash, -c, 'exit 1'], reads: [demo/**] }\n  \
                 other: { type: test, run: ['true'], reads: [] }\n";
    f.settings(&project, suite);
    search(&mut f, &[&bin, Path::new(SYSTEM)]);
    let out = f.invoke(&["run", "--no-cache", CHECK, "--json"], "one");
    let doc = crate::common::assert_json_exit(&out, 1);
    assert_eq!(doc["targets"].as_array().unwrap().len(), 1, "{doc}");
    assert_eq!(target(&doc, CHECK)["status"], "failed", "{doc}");
}

#[test]
fn removing_every_folder_stops_before_any_check_runs() {
    let (mut f, _beside) = demo();
    f.settings(
        "checks: { path: { remove: [/usr/bin, /bin] } }\n",
        "paths: [demo/**]\ncustom: { t: { type: test, run: [bash, demo/test.sh], reads: [demo/**] } }\n",
    );
    search(&mut f, &[Path::new(SYSTEM), Path::new("/bin/")]);
    let out = f.invoke(&["run", CHECK, "--json"], "one");
    let doc = crate::common::assert_json_exit(&out, 3);
    assert!(
        doc.to_string()
            .contains("checks.path.remove would leave no folder"),
        "{doc}"
    );
    assert_eq!(f.count(), 0);
}

#[test]
fn replacing_a_program_at_the_same_path_names_it_after_a_hit() {
    let (mut f, beside) = demo();
    let bin = folder(&beside, "bin");
    write_bash(&bin);
    search(&mut f, &[&bin, Path::new(SYSTEM)]);
    f.prime();
    write_script(
        &bin.join("bash"),
        "#!/bin/sh\n# changed\nexec /usr/bin/bash \"$@\"\n",
    );
    let note = ran_again(&f);
    let tool = &note["changed_tool"];
    assert_eq!(tool["name"], "bash", "{note}");
    assert_eq!(tool["before"], tool["after"]);
    assert!(tool["before"].as_str().unwrap().ends_with("bash"));
    assert!(!tool.to_string().contains(beside.path().to_str().unwrap()));
    let out = f.invoke(&["why", CHECK], "one");
    assert!(stdout(&out).contains("bash"), "{}", stdout(&out));
}
