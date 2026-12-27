use super::trace::Seen;
use super::*;
use std::fs;

/// What the lines `lines` ask for, each written as the file, its depth, the command and its words.
fn seen(root: &Path, lines: &[(&str, usize, &str, &[&str])]) -> Seen {
    let mut text = "{\"version\":{\"major\":1,\"minor\":2}}\n".to_owned();
    for (file, depth, cmd, args) in lines {
        let file = root.join(file);
        let line = serde_json::json!({
            "args": args, "cmd": cmd, "file": file, "frame": depth, "global_frame": depth,
            "line": 1, "time": 1.5,
        });
        text.push_str(&format!("{line}\n"));
    }
    let trace = root.join("trace.json");
    fs::write(&trace, text).expect("a trace");
    trace::read(&trace, root, Some(Path::new("/opt/cmake"))).expect("a trace it can read")
}

fn folder() -> tempfile::TempDir {
    tempfile::tempdir().expect("a folder")
}

/// Another machine's compiler keeps its libraries elsewhere, and its pass is the same.
#[test]
fn what_cmakes_own_scripts_ask_of_the_system_is_not_the_projects() {
    let dir = folder();
    let root = dir.path();
    let own = "/opt/cmake/Modules/Compiler.cmake";
    let value = root.join("value").display().to_string();
    let asks: &[&str] = &["EXISTS", "/etc/release"];
    let seen = seen(
        root,
        &[
            (own, 1, "if", asks),
            (own, 1, "file", &["READ", &value, "found"]),
            ("CMakeLists.txt", 1, "if", &["EXISTS", "/etc/hosts"]),
        ],
    );
    let read = [Path::new("/etc/hosts").to_owned(), root.join("value")];
    assert_eq!(seen.read, BTreeSet::from(read));
}

#[test]
fn a_short_path_is_read_from_the_projects_folder_and_not_the_functions() {
    let dir = folder();
    let root = dir.path();
    fs::create_dir(root.join("part")).expect("a folder");
    for file in ["part/value", "value"] {
        fs::write(root.join(file), "1").expect("a file");
    }
    let seen = seen(
        root,
        &[
            ("CMakeLists.txt", 1, "add_subdirectory", &["part"]),
            ("part/CMakeLists.txt", 2, "read_value", &["value"]),
            (
                "cmake/read.cmake",
                3,
                "FILE",
                &["STRINGS", "value", "found"],
            ),
        ],
    );
    assert_eq!(seen.read, BTreeSet::from([root.join("part/value")]));
    assert!(!seen.starts);
}

#[test]
fn only_what_reads_counts() {
    let dir = folder();
    let root = dir.path();
    for file in ["main.c", "out.h", "a.txt"] {
        fs::write(root.join(file), "1").expect("a file");
    }
    let whole = |name: &str| root.join(name).display().to_string();
    let (out, gone, text) = (whole("out.h"), whole("gone"), whole("a.txt"));
    let list = "CMakeLists.txt";
    let seen = seen(
        root,
        &[
            (list, 1, "add_executable", &["main", "main.c"]),
            (list, 1, "file", &["WRITE", &out, "1"]),
            (list, 1, "if", &[&text, "STREQUAL", "1"]),
            (list, 1, "if", &["NOT", "EXISTS", &gone]),
            (list, 1, "include", &["CTest"]),
            (list, 1, "include", &["user.cmake", "OPTIONAL"]),
            (list, 1, "execute_process", &["COMMAND", "uname", "-m"]),
        ],
    );
    let want = BTreeSet::from([root.join("gone"), root.join("user.cmake")]);
    assert_eq!(seen.read, want);
    assert_eq!(seen.written, BTreeSet::from([root.join("out.h")]));
    assert!(!seen.starts);
}

#[test]
fn a_pattern_lists_the_folder_before_its_first_sign() {
    let dir = folder();
    let root = dir.path();
    let deep = root.join("src/*/x.c").display().to_string();
    let list = "CMakeLists.txt";
    let seen = seen(
        root,
        &[
            (list, 1, "file", &["GLOB", "found", "tests/*.c", &deep]),
            (list, 1, "file", &["GLOB_RECURSE", "all", "lib/*.c"]),
        ],
    );
    let want = [("lib", true), ("src", true), ("tests", false)];
    let want = want.map(|(name, deep)| (root.join(name), deep));
    assert_eq!(seen.listed, BTreeMap::from(want));
}

#[test]
fn a_started_program_counts_once_it_is_pointed_at_the_checkout() {
    let dir = folder();
    let root = dir.path();
    let place = root.display().to_string();
    let args = ["COMMAND", "git", "describe", "WORKING_DIRECTORY", &place];
    assert!(seen(root, &[("CMakeLists.txt", 1, "execute_process", &args)]).starts);
}

#[test]
fn a_trace_that_is_cut_off_is_no_answer() {
    let dir = folder();
    let trace = dir.path().join("trace.json");
    fs::write(&trace, "{\"version\":{}}\n{\"args\":[\"a\"").expect("a trace");
    assert!(trace::read(&trace, dir.path(), None).is_err());
}

/// Such as a header that the project writes into its own source tree at each configure.
#[test]
fn what_the_call_wrote_itself_does_not_ask_for_the_next_one() {
    let dir = folder();
    let root = dir.path().join("project");
    fs::create_dir(&root).expect("a folder");
    let (made, edited) = (root.join("made.h"), root.join("value"));
    fs::write(&edited, "1").expect("a file");
    let before = tree(&root, None).expect("the files");
    let started = crate::changes::now();
    fs::write(&made, "1").expect("a file");
    let trace = dir.path().join("trace.json");
    let args = |args: &[&str], cmd: &str| {
        let file = root.join("CMakeLists.txt");
        serde_json::json!({ "args": args, "cmd": cmd, "file": file, "global_frame": 1 })
    };
    let made_path = made.display().to_string();
    let lines = [
        args(&[], "version"),
        args(&["WRITE", &made_path, "1"], "file"),
        args(&["EXISTS", &made_path], "if"),
        args(&["COMMAND", "sh", &made_path], "execute_process"),
    ];
    fs::write(&trace, lines.map(|line| line.to_string()).join("\n")).expect("a trace");
    let own = Own {
        root: &root,
        build: &dir.path().join("build"),
        cmake: None,
    };
    let asked = Asked::read(&trace, &own, started, before).expect("an answer");
    assert_eq!(asked.configure(&root, None), Ok(Configure::Keep));
    fs::write(&edited, "22").expect("an edit");
    assert_eq!(asked.configure(&root, None), Ok(Configure::FreshCache));
    fs::write(&made, "22").expect("an edit");
    assert_eq!(asked.configure(&root, None), Ok(Configure::FreshCache));
}

/// A program the configure starts in the checkout may read any file there, unless the project's
/// config promises what such programs read.
#[test]
fn a_program_pointed_at_the_checkout_reads_what_the_project_promises() {
    let dir = folder();
    let root = dir.path().join("project");
    for folder in ["scripts", "src"] {
        fs::create_dir_all(root.join(folder)).expect("a folder");
    }
    let (data, source, look) = (
        root.join("scripts/data.txt"),
        root.join("src/a.c"),
        root.join("config.h"),
    );
    fs::write(&data, "1").expect("a file");
    fs::write(&source, "1").expect("a file");
    let place = root.display().to_string();
    let lines = [(
        "CMakeLists.txt",
        1,
        "execute_process",
        &[
            "COMMAND",
            "python3",
            "scripts/gen.py",
            "WORKING_DIRECTORY",
            place.as_str(),
        ][..],
    )];
    assert!(seen(&root, &lines).starts);
    let trace = root.join("trace.json");
    let own = Own {
        root: &root,
        build: &dir.path().join("build"),
        cmake: None,
    };
    let promise = Promise {
        reads: vec!["scripts/**".into()],
        looks: vec!["config.h".into()],
    };
    let read = |promise: Option<&Promise>| {
        let before = tree(&root, promise).expect("the files");
        Asked::read(&trace, &own, crate::changes::now(), before).expect("an answer")
    };
    let (narrow, whole) = (read(Some(&promise)), read(None));
    let promised = |asked: &Asked| asked.configure(&root, Some(&promise));
    assert_eq!(promised(&narrow), Ok(Configure::Keep));
    fs::write(&source, "22").expect("an edit");
    assert_eq!(promised(&narrow), Ok(Configure::Keep));
    assert_eq!(whole.configure(&root, None), Ok(Configure::FreshCache));
    fs::write(&look, "").expect("a file");
    assert_eq!(promised(&narrow), Ok(Configure::FreshCache));
    fs::remove_file(&look).expect("no file");
    assert_eq!(promised(&narrow), Ok(Configure::Keep));
    // Another promise, or none, is no answer for the old one.
    let other = Promise {
        reads: vec!["scripts/*.py".into()],
        looks: Vec::new(),
    };
    assert_eq!(
        narrow.configure(&root, Some(&other)),
        Ok(Configure::FreshCache)
    );
    assert_eq!(narrow.configure(&root, None), Ok(Configure::FreshCache));
    fs::write(&data, "22").expect("an edit");
    assert_eq!(promised(&narrow), Ok(Configure::FreshCache));
}

/// The RAM disk lies among the devices, and its files are a project's like any others. A device has
/// no contents that a configure could rest on, so only its coming and going counts.
#[cfg(target_os = "linux")]
#[test]
fn a_file_on_the_ram_disk_counts_and_a_devices_times_do_not() {
    let dir = tempfile::tempdir_in("/dev/shm").expect("a folder on the RAM disk");
    let root = dir.path();
    let value = root.join("value");
    fs::write(&value, "10").expect("a file");
    let gone = root.join("gone").display().to_string();
    let pattern = root.join("*.local").display().to_string();
    let lines: [(&str, usize, &str, &[&str]); 4] = [
        ("CMakeLists.txt", 1, "file", &["STRINGS", "value", "found"]),
        ("CMakeLists.txt", 1, "file", &["GLOB", "found", &pattern]),
        ("CMakeLists.txt", 1, "if", &["EXISTS", &gone]),
        ("CMakeLists.txt", 1, "if", &["EXISTS", "/dev/null"]),
    ];
    seen(root, &lines);
    let own = Own {
        root,
        build: &root.join("build"),
        cmake: None,
    };
    // The call started well after the files were written, or their contents count as not known.
    let started = (crate::changes::now().0 + 5, 0);
    let before = tree(root, None).expect("the files");
    let asked = Asked::read(&root.join("trace.json"), &own, started, before).expect("an answer");
    let now = || asked.configure(root, None);
    assert_eq!(now(), Ok(Configure::Keep));
    assert_eq!(asked.files["/dev/null"], Stamp::of(Path::new("/dev/zero")));
    fs::write(root.join("new.local"), "").expect("a file");
    assert_eq!(now(), Ok(Configure::Again));
    fs::write(&gone, "").expect("a file");
    assert_eq!(now(), Ok(Configure::FreshCache));
    fs::remove_file(&gone).expect("no file");
    fs::write(&value, "11 is another value").expect("an edit");
    assert_eq!(now(), Ok(Configure::FreshCache));
}

/// What a project with a configure program started in the checkout, and a promise of
/// `scripts/**` and `config.h`, records; `before` is called between the snapshot and the record.
fn promised(root: &Path, build: &Path, before: impl FnOnce()) -> (Asked, Promise) {
    let place = root.display().to_string();
    let lines = [(
        "CMakeLists.txt",
        1,
        "execute_process",
        &[
            "COMMAND",
            "python3",
            "scripts/gen.py",
            "WORKING_DIRECTORY",
            place.as_str(),
        ][..],
    )];
    assert!(seen(root, &lines).starts);
    let promise = Promise {
        reads: vec!["scripts/**".into()],
        looks: vec!["config.h".into()],
    };
    let own = Own {
        root,
        build,
        cmake: None,
    };
    let tree = tree(root, Some(&promise)).expect("the files");
    before();
    let trace = root.join("trace.json");
    let asked = Asked::read(&trace, &own, crate::changes::now(), tree);
    (asked.expect("an answer"), promise)
}

/// An edit behind a link that the promise reaches, to a file or to a folder, is no edit the
/// link's own record shows.
#[cfg(unix)]
#[test]
fn a_promise_that_reaches_a_link_is_no_narrower_than_the_checkout() {
    for (link, target, edited) in [
        ("scripts/val.txt", "../other/val.txt", "other/val.txt"),
        ("scripts/lib", "../shared", "shared/gen.py"),
    ] {
        let dir = folder();
        let root = dir.path().join("project");
        for folder in ["scripts", "other", "shared"] {
            fs::create_dir_all(root.join(folder)).expect("a folder");
        }
        fs::write(root.join("other/val.txt"), "1").expect("a file");
        fs::write(root.join("shared/gen.py"), "1").expect("a file");
        std::os::unix::fs::symlink(target, root.join(link)).expect("a link");
        let (asked, promise) = promised(&root, &dir.path().join("build"), || {});
        assert_eq!(asked.configure(&root, Some(&promise)), Ok(Configure::Keep));
        fs::write(root.join(edited), "22").expect("an edit");
        assert_ne!(
            asked.configure(&root, Some(&promise)),
            Ok(Configure::Keep),
            "{link}"
        );
    }
}

/// What is at a path the promise looks at counts as the call found it, not as it is once the
/// call ended.
#[test]
fn a_look_counts_as_it_was_when_the_call_started() {
    let dir = folder();
    let root = dir.path().join("project");
    fs::create_dir_all(root.join("scripts")).expect("a folder");
    let look = root.join("config.h");
    let (asked, promise) = promised(&root, &dir.path().join("build"), || {
        fs::write(&look, "").expect("a file that came while the call ran");
    });
    assert_ne!(asked.configure(&root, Some(&promise)), Ok(Configure::Keep));
}

/// A program may have set a cached value from what it read, so its read file's change, or a new
/// promise, drops the cache.
#[test]
fn a_change_a_started_program_may_have_seen_drops_the_cache() {
    let dir = folder();
    let root = dir.path().join("project");
    fs::create_dir_all(root.join("scripts")).expect("a folder");
    fs::write(root.join("scripts/mode.txt"), "ON").expect("a file");
    let (asked, promise) = promised(&root, &dir.path().join("build"), || {});
    assert_eq!(asked.configure(&root, None), Ok(Configure::FreshCache));
    fs::write(root.join("scripts/mode.txt"), "OFF").expect("an edit");
    assert_eq!(
        asked.configure(&root, Some(&promise)),
        Ok(Configure::FreshCache)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn literal_exists_keeps_its_answer_and_refuses_a_redirect() {
    let dir = folder();
    let root = dir.path();
    let file = root.join("input");
    let other = root.join("other");
    let missing = root.join("missing");
    fs::write(&file, "first").unwrap();
    fs::write(&other, "second").unwrap();
    let list = "CMakeLists.txt";
    seen(
        root,
        &[
            (list, 1, "if", &["EXISTS", file.to_str().unwrap()]),
            (list, 1, "elseif", &["EXISTS", missing.to_str().unwrap()]),
        ],
    );
    let own = Own {
        root,
        build: &root.join("build"),
        cmake: None,
    };
    let started = (crate::changes::now().0 + 5, 0);
    let before = tree(root, None).unwrap();
    let asked = Asked::read(&root.join("trace.json"), &own, started, before).unwrap();
    let now = || asked.configure(root, None).unwrap();
    fs::write(&file, "new contents").unwrap();
    assert_eq!(now(), Configure::Keep);
    fs::write(&missing, "arrived").unwrap();
    assert_eq!(now(), Configure::FreshCache);
    fs::remove_file(missing).unwrap();
    assert_eq!(now(), Configure::Keep);
    fs::remove_file(&file).unwrap();
    assert_eq!(now(), Configure::FreshCache);
    std::os::unix::fs::symlink(other, file).unwrap();
    assert_eq!(now(), Configure::FreshCache);
}
