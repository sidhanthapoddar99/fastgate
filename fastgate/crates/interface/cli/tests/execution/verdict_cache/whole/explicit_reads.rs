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
