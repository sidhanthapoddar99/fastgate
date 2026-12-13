use super::*;

const BUILT: Moment = (1000, 0);

fn file(time: i64, compiled: bool) -> Known {
    Known {
        stamp: Some(Stamp(1, (time, 0), None)),
        listed: true,
        compiled,
    }
}

fn files(files: &[(&str, Known)]) -> Files {
    let pairs = files
        .iter()
        .map(|(path, known)| ((*path).to_owned(), known.clone()));
    Files(pairs.collect())
}

#[test]
fn the_configure_call_follows_what_changed() {
    let old = [
        ("/p/CMakeLists.txt", file(1, false)),
        ("/p/a.c", file(1, true)),
    ];
    let gone = Known {
        stamp: None,
        listed: false,
        compiled: true,
    };
    let with = |more: &[(&str, Known)]| {
        let mut all = files(&old);
        all.0.extend(files(more).0);
        all
    };
    for (now, expected) in [
        (with(&[]), Configure::Keep),
        (with(&[("/p/a.c", file(2, true))]), Configure::Keep),
        (with(&[("/p/b.c", file(2, false))]), Configure::Again),
        (with(&[("/p/a.c", gone.clone())]), Configure::Again),
        (
            with(&[("/p/CMakeLists.txt", file(2, false))]),
            Configure::FreshCache,
        ),
        (
            with(&[("/p/cmake/x.cmake", file(1, false))]),
            Configure::FreshCache,
        ),
        (with(&[("/p/CMakeLists.txt", gone)]), Configure::FreshCache),
    ] {
        assert_eq!(files(&old).configure(&now), expected, "{now:?}");
    }
}

#[test]
fn only_a_change_that_times_hide_is_unseen() {
    let mut unknown = file(1, true);
    unknown.stamp = None;
    let old = files(&[
        ("/p/a.h", file(500, true)),
        ("/p/data.txt", file(500, false)),
        ("/p/during.c", unknown),
    ]);
    let named = |path: &str| path == "/p/data.txt";
    let unseen = |more: &[(&str, Known)]| {
        let mut now = old.clone();
        now.0.extend(files(more).0);
        old.unseen(&now, BUILT, &named).map(str::to_owned)
    };
    assert_eq!(unseen(&[]), None);
    for (path, known, expected) in [
        // Newer than the build, so the build tool sees it.
        ("/p/a.h", file(1001, true), false),
        ("/p/a.h", file(400, true), true),
        ("/p/a.h", file(600, true), true),
        ("/p/data.txt", file(400, false), true),
        ("/p/during.c", file(999, true), true),
        // New files: one can hide the header of its name, the others cannot.
        ("/p/first/a.h", file(1001, false), true),
        ("/p/first/b.h", file(400, false), false),
        ("/p/first/during.c", file(1001, false), false),
    ] {
        let seen = unseen(&[(path, known.clone())]);
        assert_eq!(seen.as_deref(), expected.then_some(path), "{known:?}");
    }
    let unnamed = old.look(Path::new("/nonexistent"));
    assert!(unnamed.is_err());
}

#[test]
fn a_file_that_changed_while_the_build_ran_is_not_known() {
    let dir = tempfile::tempdir().expect("a folder");
    let put = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).expect("a file");
        path.to_str().expect("UTF-8").to_owned()
    };
    let (kept, changed) = (put("kept.h", "1"), put("changed.h", "1"));
    let mut files = Files::default().look(dir.path()).expect("a look");
    let outside = tempfile::tempdir().expect("another folder");
    let system = outside.path().join("system.h");
    std::fs::write(&system, "1").expect("a header");
    let system = system.to_str().expect("UTF-8").to_owned();
    put("changed.h", "22");
    let read = [kept.clone(), changed.clone(), system.clone()];
    files.read(read, now());
    assert!(files.0[&kept].stamp.is_some() && files.0[&kept].compiled);
    assert_eq!(files.0[&changed].stamp, None);
    // It was written a moment before the build, so whether the build read this text is not sure.
    assert_eq!(files.0[&system].stamp, None);
    let mut later = Files::default();
    later.read([system.clone()], (now().0 + 60, 0));
    assert!(later.0[&system].stamp.is_some());
}

#[test]
fn a_checkout_gives_its_own_files_and_a_plain_folder_every_file() {
    let dir = tempfile::tempdir().expect("a folder");
    std::fs::create_dir_all(dir.path().join("sub/.git")).expect("a folder");
    for name in ["a.c", "sub/b.c", "sub/.git/config"] {
        std::fs::write(dir.path().join(name), "").expect("a file");
    }
    let mut files = listed(dir.path()).expect("the files");
    files.sort();
    let expected = ["a.c", "sub/b.c"].map(|name| dir.path().join(name).display().to_string());
    assert_eq!(files, expected);
}
