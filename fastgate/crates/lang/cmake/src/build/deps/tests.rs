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
    let (found, made) = read(&none, dir.path(), (0, 0), false, run).expect("the files");
    assert_eq!(found.into_iter().collect::<Vec<_>>(), ["/p/a.c"]);
    assert_eq!(made.into_iter().collect::<Vec<_>>(), ["gen/made.h"]);
    let later = (crate::changes::now().0 + 60, 0);
    let (found, made) = read(&none, dir.path(), later, true, run).expect("none");
    assert!(found.is_empty() && made.is_empty(), "{found:?} {made:?}");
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
        assert_eq!(
            (&*argv[0], &*argv[4], argv.len()),
            ("/bin/ninja", "deps", 5)
        );
        let said = "a.o: #deps 2, deps mtime 1 (VALID)\n    /p/a.c\n    gen/made.h\n";
        said.lines().for_each(give);
        Ok(())
    };
    let (found, made) = read(&entries, dir.path(), (0, 0), false, run).expect("the files");
    assert_eq!(found.into_iter().collect::<Vec<_>>(), ["/p/a.c"]);
    assert_eq!(made.into_iter().collect::<Vec<_>>(), ["gen/made.h"]);
}

/// A Ninja folder with a log that names `a.o`, written now, and `b.o`, written an hour ago.
fn ninja_folder() -> (tempfile::TempDir, BTreeMap<String, String>) {
    let dir = tempfile::tempdir().expect("a folder");
    let put = |name: &str, text: &str| fs::write(dir.path().join(name), text).expect("a file");
    put(".ninja_deps", "");
    put(
        ".ninja_log",
        "# ninja log v5\n1\t2\t3\ta.o\tf00\n1\t2\t3\tb.o\tf01\n",
    );
    put("a.o", "");
    put("b.o", "");
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let old = fs::File::options().write(true).open(dir.path().join("b.o"));
    old.and_then(|file| file.set_modified(hour_ago))
        .expect("an old time");
    let program = ("CMAKE_MAKE_PROGRAM".to_owned(), "/bin/ninja".to_owned());
    (dir, BTreeMap::from([program]))
}

/// The moment a minute ago, after `b.o` and before `a.o`.
fn a_minute_ago() -> crate::changes::Moment {
    (crate::changes::now().0 - 60, 0)
}

#[test]
fn after_a_whole_build_ninja_is_asked_only_of_the_outputs_it_made() {
    let (dir, entries) = ninja_folder();
    let asked = std::cell::RefCell::new(Vec::new());
    let run: Run<'_> = &|argv, give| {
        asked.borrow_mut().push(argv[5..].to_vec());
        give("a.o: #deps 1, deps mtime 1 (VALID)");
        give("    /p/a.h");
        Ok(())
    };
    let (found, _) = read(&entries, dir.path(), a_minute_ago(), true, run).expect("the files");
    assert_eq!(found.into_iter().collect::<Vec<_>>(), ["/p/a.h"]);
    assert_eq!(*asked.borrow(), [["a.o"]]);
}

#[test]
fn a_cut_off_build_a_failed_question_or_an_unread_log_asks_for_every_output() {
    let every = |whole: bool, fails: bool, log: Option<&str>| {
        let (dir, entries) = ninja_folder();
        if let Some(log) = log {
            fs::write(dir.path().join(".ninja_log"), log).expect("a log");
        }
        let asked = std::cell::RefCell::new(Vec::new());
        let run: Run<'_> = &|argv, _| {
            asked.borrow_mut().push(argv[5..].to_vec());
            match fails && argv.len() > 5 {
                true => Err("unknown target".to_owned()),
                false => Ok(()),
            }
        };
        read(&entries, dir.path(), a_minute_ago(), whole, run).expect("the files");
        asked.into_inner()
    };
    let whole: Vec<Vec<String>> = vec![vec![]];
    assert_eq!(every(false, false, None), whole, "after a cut off build");
    let first = vec![vec!["a.o".to_owned()], vec![]];
    assert_eq!(every(true, true, None), first, "when the question fails");
    let torn = "# ninja log v5\n1\t2\t3\ta.o\n";
    assert_eq!(every(true, false, Some(torn)), whole, "with a torn log");
    assert_eq!(every(true, false, Some("")), whole, "with an empty log");
}

#[test]
fn a_build_that_made_nothing_asks_ninja_nothing() {
    let (dir, entries) = ninja_folder();
    let run: Run<'_> = &|_, _| unreachable!("nothing was made");
    let later = (crate::changes::now().0 + 60, 0);
    let (found, made) = read(&entries, dir.path(), later, true, run).expect("none");
    assert!(found.is_empty() && made.is_empty(), "{found:?} {made:?}");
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
