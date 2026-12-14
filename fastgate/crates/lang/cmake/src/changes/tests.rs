use super::*;

const BUILT: Moment = (1000, 0);

fn file(time: i64, compiled: bool) -> Known {
    Known {
        stamp: Some(Stamp(1, (time, 0), None)),
        listed: true,
        compiled,
        bytes: None,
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
        bytes: None,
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
    let read = [kept.clone(), changed.clone(), system.clone()].into();
    files.read(&read, now(), true);
    assert!(files.0[&kept].stamp.is_some() && files.0[&kept].compiled);
    assert_eq!(files.0[&changed].stamp, None);
    // It was written a moment before the build, so whether the build read this text is not sure.
    assert_eq!(files.0[&system].stamp, None);
    let mut later = Files::default();
    later.read(&[system.clone()].into(), (now().0 + 60, 0), true);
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

/// What a build that read `paths` gives a pass, when none of them changed while it ran.
fn after(files: &mut Files, paths: &[&str]) -> CompiledInputs {
    let paths = paths.iter().map(|path| (*path).to_owned()).collect();
    files.read(&paths, (now().0 + 60, 0), true);
    files.compiled(&paths, &BTreeSet::new())
}

#[test]
fn a_pass_names_each_file_a_compiler_read_and_its_bytes() {
    let dir = tempfile::tempdir().expect("a folder");
    let system = dir.path().join("system.h");
    let put = |text: &str| std::fs::write(&system, text).expect("a header");
    let digest = |text: &str| CompiledDigest::File(Sha256::digest(text).into());
    let path = system.to_str().expect("UTF-8");
    put("one");
    let mut files = Files::default();
    let first = after(&mut files, &[path]);
    assert_eq!(first.files, [(system.clone(), digest("one"))].into());
    assert_eq!(first.refusal, None);
    // A later build that compiles nothing rests on it still, with the bytes it has by then.
    put("three");
    let checkout = tempfile::tempdir().expect("a checkout");
    let mut files = files.look(checkout.path()).expect("a look");
    let later = after(&mut files, &[]);
    assert_eq!(later.files, [(system.clone(), digest("three"))].into());
    // One that went before the build matters to no object it left.
    let other = dir.path().join("other.h");
    std::fs::write(&other, "").expect("a header");
    std::fs::remove_file(&system).expect("no header");
    let mut files = files.look(checkout.path()).expect("a look");
    let last = after(&mut files, &[other.to_str().expect("UTF-8")]);
    assert_eq!((last.files.len(), last.refusal), (1, None));
}

#[test]
fn a_pass_is_refused_when_a_file_the_compilers_read_is_not_known() {
    let dir = tempfile::tempdir().expect("a folder");
    let header = dir.path().join("a.h");
    let path = header.to_str().expect("UTF-8");
    let refused = |inputs: CompiledInputs, part: &str| {
        let why = inputs.refusal.expect("a reason");
        assert!(why.contains(part), "{why}");
    };
    refused(after(&mut Files::default(), &[]), "does not name");
    // The compiler named it, and it went while the build ran.
    refused(after(&mut Files::default(), &[path]), path);
    // A folder in its place gives no bytes.
    std::fs::create_dir(&header).expect("a folder");
    refused(after(&mut Files::default(), &[path]), path);
    std::fs::remove_dir(&header).expect("no folder");
    // It changed between the build's end and the look at its bytes.
    std::fs::write(&header, "1").expect("a header");
    let paths = [path.to_owned()].into();
    let mut files = Files::default();
    files.read(&paths, (now().0 + 60, 0), true);
    std::fs::write(&header, "22").expect("a header");
    refused(files.compiled(&paths, &BTreeSet::new()), path);
}
