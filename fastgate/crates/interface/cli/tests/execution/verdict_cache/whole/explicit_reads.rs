//! End-to-end coverage of the final scope, after the shared inventory is projected.
use super::{COMMAND, Project, commit, document};
use std::fs;

fn check_edit(project: &Project, path: &str, other: &str, computed: bool) {
    project.write(path, "1\n");
    let first = project.fresh_once("the input passed and was reused");
    assert_eq!(
        first["diagnostics"].to_string().contains("FG4024"),
        computed,
        "{first}"
    );
    project.write(other, "unrelated");
    project.reused("the excluded sibling is still an output");
    project.write(path, "0\n");
    let out = project
        .sample
        .kept_command()
        .args(["run", "--json", "t"])
        .output()
        .unwrap();
    let (report, exit) = document(&out);
    assert_eq!(exit, 1, "{report}");
    assert_eq!(project.ran(), 2, "{report}");
}

#[test]
fn creating_an_unrelated_output_root_does_not_move_a_nested_read() {
    let p = Project::command(&format!("{COMMAND}reads=['data/**']\n"));
    p.write(".gitignore", "/output/\n");
    p.write(".fastignore", "/output/\n");
    p.write("data/input", "ok");
    p.write(
        "note",
        "echo run >> 'GIT/ran'\nmkdir -p output && grep -q ok data/input\n",
    );
    commit(p.root(), "a nested read beside a new build root");
    p.fresh_once("the build left the declared read unchanged");
}

#[test]
fn a_missing_plain_read_can_reuse_only_until_it_appears() {
    let p = Project::command(&format!("{COMMAND}reads=['out/sub/optional.in']\n"));
    p.write(".gitignore", "/out/\n");
    p.write(".fastignore", "/out/\n");
    p.write(
        "note",
        "echo run >> 'GIT/ran'\ntest ! -f out/sub/optional.in\n",
    );
    commit(p.root(), "an absent file under an ignored directory");
    p.fresh_once("absence can be verified");
    p.write("out/sub/optional.in", "present");
    let out = p
        .sample
        .kept_command()
        .args(["run", "--json", "t"])
        .output()
        .unwrap();
    let (report, exit) = document(&out);
    assert_eq!(exit, 1, "{report}");
    assert_eq!(p.ran(), 2, "{report}");
}

fn addable(computed: bool) {
    let start = if computed {
        "tool=true\n\"$tool\""
    } else {
        "true"
    };
    let p = Project::command(&format!("{COMMAND}reads=['out/source.txt']\n"));
    p.write(".fastignore", "/out/\n");
    p.write(
        "note",
        &format!(
            "echo run >> 'GIT/ran'\n{start}\nread value < out/source.txt\ntest \"$value\" = 1\n"
        ),
    );
    commit(p.root(), "an explicit read of an untracked input");
    check_edit(&p, "out/source.txt", "out/other.txt", computed);
}

#[test]
fn boundary_keeps_an_addable_read() {
    addable(false);
}

#[test]
fn computed_command_keeps_an_addable_read() {
    addable(true);
}

#[test]
fn a_migrated_wildcard_read_reaches_through_a_git_ignored_parent() {
    let p = Project::command(COMMAND);
    p.write(".gitignore", "logs/\n");
    p.write(
        "note",
        "echo run >> 'GIT/ran'\nread value < app/logs/input.json\ntest \"$value\" = 1\n",
    );
    let dir = p.root().join(".fastgate/boundaries");
    let file = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
    let mut boundary = fs::read_to_string(&file).unwrap();
    boundary.push_str("\ninclude-ignored=['**/logs/input.json']\n");
    fs::write(&file, boundary).unwrap();
    fs::write(
        p.root().join("fastgate.toml"),
        "[cache]\nexclude=['logs']\n",
    )
    .unwrap();
    let migration = p
        .sample
        .kept_command()
        .args(["config", "migrate", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = document(&migration);
    assert_eq!(exit, 0, "{doc}");
    assert!(fs::read_to_string(file).unwrap().contains("reads"));
    assert_eq!(
        fs::read_to_string(p.root().join(".fastignore")).unwrap(),
        "logs\n"
    );
    commit(p.root(), "migrate the target's input");
    check_edit(&p, "app/logs/input.json", "app/logs/other.json", false);
}

#[cfg(unix)]
fn linked_input() -> Project {
    linked_read("out/current/input.json")
}

#[cfg(unix)]
fn linked_read(read: &str) -> Project {
    let p = Project::command(&format!("{COMMAND}reads=['{read}']\n"));
    p.write(".gitignore", "/out/\n");
    p.write(".fastignore", "/out/\n");
    p.write(
        "note",
        "echo run >> 'GIT/ran'\nread value < out/current/input.json\ntest \"$value\" = 1\n",
    );
    p.write("out/v1/input.json", "1\n");
    p.write("out/v2/input.json", "1\n");
    std::os::unix::fs::symlink("v1", p.root().join("out/current")).unwrap();
    commit(p.root(), "read through an ignored folder link");
    p
}

#[cfg(unix)]
#[test]
fn a_read_through_a_folder_link_tracks_the_destination() {
    let p = linked_input();
    check_edit(&p, "out/v1/input.json", "out/v1/other.json", false);
}

#[cfg(unix)]
#[test]
fn a_read_through_a_folder_link_tracks_retargeting_even_with_identical_bytes() {
    let p = linked_input();
    p.fresh_once("the initial link");
    let link = p.root().join("out/current");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("v2", &link).unwrap();
    p.fresh_once("the link now selects a different folder");
    p.write("out/v1/input.json", "0\n");
    p.reused("the old destination no longer counts");
}

#[cfg(unix)]
#[test]
fn a_read_through_a_folder_link_tracks_an_intermediate_hop() {
    let p = linked_input();
    let link = p.root().join("out/current");
    let middle = p.root().join("out/middle");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("middle", link).unwrap();
    std::os::unix::fs::symlink("v1", &middle).unwrap();
    p.fresh_once("both links resolve to the first folder");
    fs::remove_file(&middle).unwrap();
    std::os::unix::fs::symlink("v2", middle).unwrap();
    p.fresh_once("only the intermediate link changed");
}

#[cfg(unix)]
#[test]
fn a_read_through_a_folder_link_stores_nothing_for_a_broken_chain() {
    let p = linked_input();
    p.write(
        "note",
        "echo run >> 'GIT/ran'\ntest ! -e out/current/input.json\n",
    );
    commit(p.root(), "allow a missing input");
    let link = p.root().join("out/current");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("missing", link).unwrap();
    p.fresh("the command accepts an absent input");
    let report = p.fresh("the link could not be resolved");
    assert!(
        report.to_string().contains("unresolved link destination"),
        "{report}"
    );
}

#[cfg(unix)]
#[test]
fn a_read_through_a_tracked_folder_link_counts_ignored_files_beside_tracked_source() {
    mixed("out/current/input.json");
}

#[cfg(unix)]
#[test]
fn a_glob_through_a_tracked_folder_link_counts_ignored_files_beside_tracked_source() {
    mixed("out/cur*/input.json");
}

#[cfg(unix)]
fn mixed(read: &str) {
    let p = linked_read(read);
    p.write(".gitignore", "/out/v1/input.json\n/out/v2/input.json\n");
    p.write("out/v1/README", "first\n");
    p.write("out/v2/README", "second\n");
    commit(
        p.root(),
        "track the alias and source beside each ignored input",
    );
    p.fresh_once("a tracked link into a mixed folder");
    let link = p.root().join("out/current");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("v2", link).unwrap();
    p.fresh_once("the tracked link now points at an identical input");
    p.write("out/v2/input.json", "0\n");
    let out = p
        .sample
        .kept_command()
        .args(["run", "--json", "t"])
        .output()
        .unwrap();
    let (report, exit) = document(&out);
    assert_eq!(exit, 1, "{report}");
    assert_eq!(p.ran(), 3, "{report}");
}

#[cfg(unix)]
mod late_read;
