use super::*;

#[test]
fn a_compilers_list_gives_each_file_by_its_real_name() {
    let list = "CMakeFiles/t.dir/a.c.o: /p/a.c \\\n /p/with\\ space.h /p/cost$$.h \\\r\n  gen/b.h\n/p/a.c:\n";
    assert_eq!(
        paths(list),
        ["/p/a.c", "/p/with space.h", "/p/cost$.h", "gen/b.h"]
    );
}

#[test]
fn only_files_outside_the_build_count_and_only_of_this_build() {
    let dir = tempfile::tempdir().expect("a folder");
    let put = |name: &str, text: &str| {
        fs::write(dir.path().join(name), text).expect("a list");
    };
    put("a.c.o.d", "a.c.o: /p/a.c gen/made.h\n");
    put("notes.txt", "a.c.o: /p/no.c\n");
    let none = BTreeMap::new();
    let run: Run<'_> = &|_, _| unreachable!("Make has no list of its own");
    let found = read(&none, dir.path(), (0, 0), run).expect("the files");
    assert_eq!(found.into_iter().collect::<Vec<_>>(), ["/p/a.c"]);
    let later = (crate::changes::now().0 + 60, 0);
    assert!(
        read(&none, dir.path(), later, run)
            .expect("none")
            .is_empty()
    );
}

#[test]
fn what_cmake_read_from_elsewhere_is_named_for_make_and_for_ninja() {
    let make = "set(CMAKE_MAKEFILE_DEPENDS\n  \"CMakeCache.txt\"\n  \"/far/a b.cmake\"\n  \
                \"/cmake/CMakeCInformation.cmake\"\n  \"/p/CMakeLists.txt\"\n  )\n\
                set(CMAKE_MAKEFILE_OUTPUTS\n  \"/far/out\"\n  )\n";
    let ninja = "build build.ninja: RERUN_CMAKE | CMakeCache.txt /far/a$ b.cmake \
                 /cmake/CMakeCInformation.cmake /p/CMakeLists.txt\n  pool = console\n";
    for (name, text) in [("CMakeFiles/Makefile.cmake", make), ("build.ninja", ninja)] {
        let dir = tempfile::tempdir().expect("a folder");
        fs::create_dir(dir.path().join("CMakeFiles")).expect("a folder");
        fs::write(dir.path().join(name), text).expect("the rules");
        let known = [Path::new("/p"), Path::new("/cmake"), dir.path()];
        let found = configured(dir.path(), &known);
        assert_eq!(
            found.into_iter().collect::<Vec<_>>(),
            ["/far/a b.cmake"],
            "{name}"
        );
    }
}

#[test]
fn ninja_is_asked_for_its_own_list() {
    let dir = tempfile::tempdir().expect("a folder");
    fs::write(dir.path().join(".ninja_deps"), "").expect("its file");
    let program = ("CMAKE_MAKE_PROGRAM".to_owned(), "/bin/ninja".to_owned());
    let entries = BTreeMap::from([program]);
    let run: Run<'_> = &|argv, give| {
        assert_eq!((&*argv[0], &*argv[4]), ("/bin/ninja", "deps"));
        let said = "a.o: #deps 2, deps mtime 1 (VALID)\n    /p/a.c\n    gen/made.h\n";
        said.lines().for_each(give);
        Ok(())
    };
    let found = read(&entries, dir.path(), (0, 0), run).expect("the files");
    assert_eq!(found.into_iter().collect::<Vec<_>>(), ["/p/a.c"]);
}

#[test]
fn a_file_no_rule_names_changes_no_build() {
    let rules = ["cp /p/data.txt out".to_owned()];
    assert!(named(&rules, "/p/data.txt"));
    assert!(!named(&rules, "/p/README.md"));
    assert!(named(&rules, "/p/with space.txt"));
    assert!(named(&[], "/p/README.md"));
}

#[test]
fn a_path_that_leaves_the_checkout_through_the_link_is_named() {
    let own = ["fastgate-checkout", "build"];
    let escaped = |text: &str| escaped(&[text.to_owned()], Path::new("/h/one"), &own);
    assert_eq!(
        escaped("-I/h/one/fastgate-checkout/a -I/h/one/build/gen /h/one/build"),
        None
    );
    assert_eq!(escaped("-I/h/one/fastgate-checkout/a/../b"), None);
    assert_eq!(escaped("-I/h/one/beside/a"), Some("beside/a".to_owned()));
    let through = "-I/h/one/fastgate-checkout/a/../../beside -c";
    assert_eq!(escaped(through), Some("beside".to_owned()));
    assert_eq!(escaped("/h/one/build/../../up"), Some("../up".to_owned()));
    assert_eq!(escaped("\"/h/one/beside\""), Some("beside".to_owned()));
}
