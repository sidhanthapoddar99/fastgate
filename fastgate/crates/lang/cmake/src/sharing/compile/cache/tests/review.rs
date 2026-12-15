//! The ways a review found to give a wrong object, each built as it was found.

use super::*;

/// Builds `tree` once with `after` run as the first compile ends, then again in `tree` or in
/// another worktree after `between`, and checks the second build against the bare compiler.
fn race(main: &str, setup: &dyn Fn(&Lab, &str), after: &str, between: &dyn Fn(&Lab, &str)) {
    for other in [false, true] {
        let Some(lab) = Lab::new() else { return };
        let second = if other { "b" } else { "a" };
        for tree in ["a", "b"] {
            lab.tree(tree, main);
            setup(&lab, tree);
        }
        lab.arm("after", "a", after);
        let (first, _) = lab.build("a", &[], None, &[]);
        assert!(first.how.starts_with("compiled: "), "{first:?}");
        between(&lab, second);
        let (cached, bare) = lab.build(second, &[], None, &[]);
        assert_eq!(cached.printed, bare, "other worktree: {other}, {cached:?}");
    }
}

#[test]
fn a_header_made_during_the_compile_in_a_folder_it_read_from_is_seen() {
    let main = light(NUMBER).replace("#include \"x.h\"", "#include \"other.h\"\n#include \"x.h\"");
    let setup = |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/near/other.h"), "\n");
    let made =
        |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/near/x.h"), "#define X 2\n");
    race(&main, &setup, "printf '#define X 2\\n' > near/x.h", &made);
}

#[test]
fn a_linked_header_pointed_elsewhere_during_the_compile_is_not_kept() {
    let main = light(NUMBER);
    let setup = |lab: &Lab, tree: &str| {
        let far = lab.path(&format!("trees/{tree}/far"));
        write(&far.join("a.h"), "#define X 1\n");
        write(&far.join("b.h"), "#define X 2\n");
        fs::remove_file(far.join("x.h")).expect("x.h goes");
        symlink("y.h", far.join("x.h")).expect("x.h links to y.h");
        symlink("a.h", far.join("y.h")).expect("y.h links to a.h");
    };
    let moved = |lab: &Lab, tree: &str| {
        let y = lab.path(&format!("trees/{tree}/far/y.h"));
        fs::remove_file(&y).expect("y.h goes");
        symlink("b.h", &y).expect("y.h links to b.h");
    };
    race(&main, &setup, "ln -sfn b.h far/y.h", &moved);
    race(&main, &setup, "ln -sfn b.h far/x.h", &moved);
}

#[test]
fn a_has_include_whose_name_a_macro_gives_is_never_kept() {
    let main = "#include <stdio.h>\n#include \"x.h\"\n#define OPT \"opt.h\"\n#if __has_include(OPT)\n\
#define Y 7\n#else\n#define Y 0\n#endif\nint main() { printf(\"%d\", X + Y); return 0; }\n";
    let made = |lab: &Lab, tree: &str| lab.write(&format!("trees/{tree}/far/opt.h"), "\n");
    let case = Case {
        main,
        flags: [&[], &[]],
        before: None,
        after: None,
        between: &made,
    };
    check(
        "has-include-computed",
        &case,
        [&["compiled compiled"], &["compiled compiled"]],
    );
    // A comment or a joined line inside the call leaves the name readable.
    let main = main.replace(
        "__has_include(OPT)",
        "__has_include(/* optional */ \\\n \"opt.h\")",
    );
    let case = Case {
        main: &main,
        ..case
    };
    check(
        "has-include-comment",
        &case,
        [&["kept kept"], &["kept kept"]],
    );
}

#[test]
fn a_list_that_is_a_link_is_replaced_not_written_through() {
    let Some(lab) = Lab::new() else { return };
    let main = light(NUMBER);
    lab.tree("a", &main);
    let (first, _) = lab.build("a", &[], None, &[]);
    assert_eq!(first.how, "kept");
    let build = lab.path("all/a/build");
    let victim = lab.path("victim");
    fs::write(&victim, "untouched").expect("a file");
    fs::remove_file(build.join("main.o.d")).expect("the list goes");
    symlink(&victim, build.join("main.o.d")).expect("a link where the list was");
    fs::remove_file(build.join("main.o")).expect("the object goes");
    let call = words::call(&lab.words("a"), &lab.path("all/a"), &build).expect("a call");
    let all = lab.path("all");
    let at = At {
        store: &lab.store,
        folder: &lab.path("all/a"),
        all: &all,
        cwd: &build,
        identity: "cxx",
        env: &|_| None,
    };
    let ended = compile(&at, lab.cxx.as_os_str(), &call).expect("a compile");
    assert_eq!(ended.how, "hit");
    assert_eq!(fs::read_to_string(&victim).expect("the file"), "untouched");
    assert!(
        !fs::symlink_metadata(build.join("main.o.d"))
            .expect("the list")
            .is_symlink()
    );
}

#[test]
fn an_empty_source_date_epoch_fixes_no_date() {
    let Some(lab) = Lab::new() else { return };
    lab.tree("a", &light("printf(\"%s\", __DATE__);"));
    let (built, _) = lab.build("a", &[], None, &[("SOURCE_DATE_EPOCH", "")]);
    assert!(built.how.contains("moment"), "{built:?}");
    let (built, _) = lab.build("a", &[], None, &[("SOURCE_DATE_EPOCH", "1700000000")]);
    assert_eq!(built.how, "kept");
}

#[test]
fn the_deployment_target_and_the_sdk_are_keyed() {
    let Some(lab) = Lab::new() else { return };
    lab.tree("a", &light(NUMBER));
    for name in [
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
        "IPHONEOS_DEPLOYMENT_TARGET",
    ] {
        let (built, _) = lab.build("a", &[], None, &[(name, "13.0")]);
        assert_eq!(built.how, "kept", "{name}");
    }
}

/// A header's `__FILE__` is the relative path the words give, so the object the store gives is
/// byte for byte the one the bare compiler makes with those words.
#[test]
fn a_header_file_object_is_the_same_with_and_without_the_store() {
    let main = "#include <stdio.h>\n#include \"where.h\"\nint main() { printf(\"%s\", where()); return 0; }\n";
    let header = "static inline const char *where() { return __FILE__; }\n";
    let Some(lab) = Lab::new() else { return };
    for tree in ["a", "b"] {
        lab.tree(tree, main);
        lab.write(&format!("trees/{tree}/far/where.h"), header);
    }
    lab.build("a", &[], None, &[]);
    let build = lab.path("all/b/build");
    let call = words::call(&lab.words("b"), &lab.path("all/b"), &build).expect("a call");
    let all = lab.path("all");
    let at = At {
        store: &lab.store,
        folder: &lab.path("all/b"),
        all: &all,
        cwd: &build,
        identity: "cxx",
        env: &|_| None,
    };
    assert_eq!(
        compile(&at, lab.cxx.as_os_str(), &call)
            .expect("a compile")
            .how,
        "hit"
    );
    let stored = fs::read(build.join("main.o")).expect("the stored object");
    let bare = Command::new("g++")
        .args(&call.words)
        .current_dir(&build)
        .status();
    assert!(bare.expect("g++").success());
    assert_eq!(
        stored,
        fs::read(build.join("main.o")).expect("the bare object")
    );
}

/// A second review: a searched folder that is a link, pointed during the compile at an older
/// folder that holds a header of the same name.
#[test]
fn a_linked_folder_pointed_elsewhere_during_the_compile_is_not_kept() {
    let main = light(NUMBER);
    let setup = |lab: &Lab, tree: &str| {
        let root = lab.path(&format!("trees/{tree}"));
        fs::remove_dir(root.join("near")).expect("near goes");
        fs::create_dir(root.join("near_old")).expect("an empty folder");
        write(&root.join("near_new/x.h"), "#define X 2\n");
        symlink("near_old", root.join("near")).expect("near links to near_old");
    };
    let moved = |lab: &Lab, tree: &str| {
        let near = lab.path(&format!("trees/{tree}/near"));
        fs::remove_file(&near).expect("the link goes");
        symlink("near_new", &near).expect("near links to near_new");
    };
    race(&main, &setup, "ln -sfn near_new near", &moved);
}
