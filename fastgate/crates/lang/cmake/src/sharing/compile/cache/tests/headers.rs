//! The cases where a header changes, appears or moves, before, during or after a compile.

use super::*;

#[test]
fn a_new_header_that_hides_another_is_a_miss() {
    let main = light(NUMBER);
    let between =
        |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/near/x.h"), "#define X 2\n");
    let case = Case {
        main: &main,
        flags: [&[], &[]],
        before: None,
        after: None,
        between: &between,
    };
    check("shadow", &case, [&["kept kept"], &["kept kept"]]);
}

#[test]
fn a_new_header_beside_the_source_is_a_miss() {
    let main = light(NUMBER);
    let between =
        |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/src/x.h"), "#define X 2\n");
    let case = Case {
        main: &main,
        flags: [&[], &[]],
        before: None,
        after: None,
        between: &between,
    };
    check("beside", &case, [&["kept kept"], &["kept kept"]]);
}

#[test]
fn a_header_that_changes_just_before_the_compile_reads_it_is_not_kept() {
    let main = light(NUMBER);
    let between =
        |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/far/x.h"), "#define X 1\n");
    let case = Case {
        main: &main,
        flags: [&[], &[]],
        before: Some("printf '#define X 2\\n' > far/x.h"),
        after: None,
        between: &between,
    };
    check("race", &case, [&["compiled kept"], &["compiled kept"]]);
}

#[test]
fn a_header_that_changes_just_after_the_compile_is_not_kept() {
    let main = light(NUMBER);
    let between =
        |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/far/x.h"), "#define X 2\n");
    let case = Case {
        main: &main,
        flags: [&[], &[]],
        before: None,
        after: Some("printf '#define X 2\\n' > far/x.h"),
        between: &between,
    };
    check(
        "race-after",
        &case,
        [&["compiled kept"], &["compiled kept"]],
    );
}

#[test]
fn a_comment_the_compiler_reads_is_part_of_the_source() {
    let body = "int n = X; switch (n) { case 1: n = 2; // fallthrough\n case 2: n = 3; } printf(\"%d\", n);";
    let main = light(body);
    let between = |lab: &Lab, tree: &str| {
        let path = lab.path(&format!("trees/{tree}/src/main.cpp"));
        let text = fs::read_to_string(&path)
            .expect("the source")
            .replace("// fallthrough", "");
        write(&path, &text);
    };
    let flags: &[&str] = &["-Werror=implicit-fallthrough=3"];
    let case = Case {
        main: &main,
        flags: [flags, flags],
        before: None,
        after: None,
        between: &between,
    };
    check("comment", &case, [&["kept failed"], &["kept failed"]]);
}

#[test]
fn a_header_that_changes_and_comes_back_finds_its_first_object() {
    let main = light(NUMBER);
    let case = Case {
        main: &main,
        flags: [&[], &[]],
        before: None,
        after: None,
        between: &none,
    };
    let between = |lab: &Lab, tree: &str| {
        lab.write(&format!("trees/{tree}/far/x.h"), "#define X 2\n");
        let (built, bare) = lab.build(tree, &[], None, &[]);
        assert_eq!((built.printed.as_str(), bare.as_str()), ("2", "2"));
        lab.write(&format!("trees/{tree}/far/x.h"), "#define X 1\n");
    };
    let back = Case {
        between: &between,
        ..case
    };
    check("header-back", &back, [&["kept hit"], &["kept hit"]]);
    let edit = |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/far/x.h"), "#define X 2\n");
    check(
        "header-edit",
        &Case {
            between: &edit,
            ..back
        },
        [&["kept kept"], &["kept kept"]],
    );
}

#[test]
fn a_new_file_that_has_include_asks_for_is_a_miss() {
    let main = "#include <stdio.h>\n#include \"x.h\"\n#if __has_include(\"extra.h\")\n#define Y 7\n#else\n#define Y 0\n#endif\nint main() { printf(\"%d\", X + Y); return 0; }\n";
    let between = |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/far/extra.h"), "\n");
    let case = Case {
        main,
        flags: [&[], &[]],
        before: None,
        after: None,
        between: &between,
    };
    check("has-include", &case, [&["kept kept"], &["kept kept"]]);
}

#[test]
fn a_computed_include_that_a_new_header_hides_is_a_miss() {
    let main = "#include <stdio.h>\n#define WHICH \"x.h\"\n#include WHICH\nint main() { printf(\"%d\", X); return 0; }\n";
    let between =
        |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/near/x.h"), "#define X 2\n");
    let case = Case {
        main,
        flags: [&[], &[]],
        before: None,
        after: None,
        between: &between,
    };
    check("computed", &case, [&["kept kept"], &["kept kept"]]);
}

#[test]
fn a_link_that_moves_during_the_compile_is_not_kept() {
    let main = light(NUMBER);
    let swap = |lab: &Lab, tree: &str| {
        let root = lab.path(&format!("trees/{tree}"));
        write(&root.join("far1/x.h"), "#define X 1\n");
        write(&root.join("far2/x.h"), "#define X 2\n");
        fs::remove_dir_all(root.join("far")).expect("far goes");
        symlink("far1", root.join("far")).expect("a link");
    };
    for other in [false, true] {
        let Some(lab) = Lab::new() else { return };
        let second = if other { "b" } else { "a" };
        lab.tree("a", &main);
        swap(&lab, "a");
        if other {
            lab.tree("b", &main);
            swap(&lab, "b");
        }
        lab.arm("before", "a", "ln -sfn far2 far");
        let (first, _) = lab.build("a", &[], None, &[]);
        assert!(first.how.starts_with("compiled"), "{first:?}");
        let root = lab.path(&format!("trees/{second}"));
        fs::remove_file(root.join("far")).expect("the link goes");
        symlink("far1", root.join("far")).expect("the first link again");
        let (cached, bare) = lab.build(second, &[], None, &[]);
        assert_eq!(
            (cached.printed.as_str(), bare.as_str()),
            ("1", "1"),
            "{cached:?}"
        );
    }
}
