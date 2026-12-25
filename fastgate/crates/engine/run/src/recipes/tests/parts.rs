//! What counts of a large copy, and what a `!` line leaves to another block.

use super::{NONE, Project, copies, target};

#[test]
fn only_the_part_of_a_large_copy_that_a_block_names_counts_for_it() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['part', 'whole']"));
    let recipes = "[recipe.copy]\nrun = [['sh', '-c', 'echo copy >> RAN; cp -r src/. out']]\n\
                   reads = ['src/**']\nwrites = ['out/**']\n"
        .to_owned()
        + &copies(
            "part",
            "out/a",
            "part.out",
            "depends-on = ['copy']\nreads = ['out/a']",
        )
        + &copies(
            "whole",
            "out/a",
            "whole.out",
            "depends-on = ['copy']\nreads = ['in']",
        );
    let files = [
        ("in", ""),
        ("out/.keep", ""),
        ("src/a", "a\n"),
        ("src/b", "b\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(&recipes, &files);
    assert_eq!(project.make(), ["copy", "part", "whole"]);
    project.write("src/b", "other\n");
    assert_eq!(project.make(), ["copy", "whole"]);
    project.write("src/a", "other\n");
    assert_eq!(project.make(), ["copy", "part", "whole"]);
}

#[test]
fn a_part_that_a_block_leaves_out_belongs_to_another_block() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['copy', 'engines']"));
    let recipes = "[recipe.copy]\nrun = [['sh', '-c', 'echo copy >> RAN; cp src/a out/a']]\n\
                   reads = ['src/**', '!src/notes']\nwrites = ['out/**', '!out/engines/**']\n"
        .to_owned()
        + &copies("engines", "in", "out/engines/x", "reads = ['in']");
    let files = [
        ("in", "one\n"),
        ("out/engines/.keep", ""),
        ("src/a", "a\n"),
        ("src/notes", "a\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(&recipes, &files);
    assert_eq!(project.make(), ["copy", "engines"]);
    assert_eq!(project.make(), NONE);
    project.write("in", "two\n");
    assert_eq!(
        project.make(),
        ["engines"],
        "its files are none of the copy"
    );
    project.write("src/a", "b\n");
    project.write("src/notes", "b\n");
    assert_eq!(project.due(), [("copy".into(), "`src/a` changed".into())]);
    assert_eq!(project.make(), ["copy"]);
    let engine = std::fs::read_to_string(project.path("out/engines/x")).unwrap();
    assert_eq!(engine, "two\n", "the copy leaves them");
}

#[test]
fn a_block_behind_one_that_does_not_say_what_it_makes_is_never_kept() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['b']"));
    let recipes = copies("a", "in", "a.out", "reads = ['in']").replace("writes = ['a.out']\n", "")
        + &copies(
            "b",
            "a.out",
            "b.out",
            "depends-on = ['a']\nreads = ['other']",
        );
    let files = [
        ("in", "one\n"),
        ("other", ""),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(&recipes, &files);
    assert_eq!(project.make(), ["a", "b"]);
    project.write("in", "two\n");
    assert_eq!(project.make(), ["a", "b"]);
    assert_eq!(
        std::fs::read_to_string(project.path("b.out")).unwrap(),
        "two\n"
    );
}
