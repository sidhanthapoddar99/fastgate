//! What counts of a large copy, and what a `!` line leaves to another block.

use super::{NONE, Project, copies};

#[test]
fn only_the_part_of_a_large_copy_that_a_block_names_counts_for_it() {
    if crate::test_process::reran() {
        return;
    }
    let copy = "run: [[sh, -c, 'echo copy >> RAN; cp -r src/. out']]\n\
                reads: ['src/**']\nwrites: ['out/**']\n";
    let (part, whole) = ("reads: [out/a]", "reads: [in]");
    let recipes = [
        ("copy", copy.to_owned()),
        copies(
            "part",
            "out/a",
            "part.out",
            &format!("recipes: [copy]\n{part}"),
        ),
        copies(
            "whole",
            "out/a",
            "whole.out",
            &format!("recipes: [copy]\n{whole}"),
        ),
    ];
    let files = [
        ("in", ""),
        ("out/.keep", ""),
        ("src/a", "a\n"),
        ("src/b", "b\n"),
    ];
    let project = Project::new(&recipes, "part, whole", &files);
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
    let copy = "run: [[sh, -c, 'echo copy >> RAN; cp src/a out/a']]\n\
                reads: ['src/**', '!src/notes']\nwrites: ['out/**', '!out/engines/**']\n";
    let recipes = [
        ("copy", copy.to_owned()),
        copies("engines", "in", "out/engines/x", "reads: [in]"),
    ];
    let files = [
        ("in", "one\n"),
        ("out/engines/.keep", ""),
        ("src/a", "a\n"),
        ("src/notes", "a\n"),
    ];
    let project = Project::new(&recipes, "copy, engines", &files);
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
    let (name, silent) = copies("a", "in", "a.out", "reads: [in]");
    let recipes = [
        (name, silent.replace("writes: [a.out]\n", "")),
        copies("b", "a.out", "b.out", "recipes: [a]\nreads: [other]"),
    ];
    let project = Project::new(&recipes, "b", &[("in", "one\n"), ("other", "")]);
    assert_eq!(project.make(), ["a", "b"]);
    project.write("in", "two\n");
    assert_eq!(project.make(), ["a", "b"]);
    assert_eq!(
        std::fs::read_to_string(project.path("b.out")).unwrap(),
        "two\n"
    );
}
