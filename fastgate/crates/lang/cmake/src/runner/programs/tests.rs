mod loader;

use super::facts::cmake_own;

#[test]
fn cmake_s_own_files_are_no_test_s_input() {
    for path in [
        "CMakeFiles/t.dir/a.o",
        "sub/CMakeFiles/x",
        "CTestTestfile.cmake",
        "a/Makefile",
        ".git/HEAD",
        "Testing/Temporary/LastTest.log",
    ] {
        assert!(cmake_own(path), "{path}");
    }
    for path in [
        "suite.datax",
        "data_files/key.pem",
        "Makefile.data",
        "files/CMakeFilesList",
    ] {
        assert!(!cmake_own(path), "{path}");
    }
}

#[test]
fn only_a_first_attempt_keeps_a_pass() {
    use fastgate_run::{CaseId, CaseResult, Reported};
    let mut row = CaseResult::new(CaseId("t".into()), Reported::Passed, None);
    row.retries = Some(0);
    assert!(super::passed_within(&row, None));
    row.retries = Some(1);
    assert!(
        !super::passed_within(&row, None),
        "the second attempt that a clash brings"
    );
    row.retries = None;
    assert!(
        !super::passed_within(&row, None),
        "a runner that cannot say"
    );
}

#[test]
fn a_flag_s_value_and_each_part_of_a_variable_may_name_a_path() {
    let words = |list: &[&str]| {
        list.iter()
            .map(|word| (*word).to_owned())
            .collect::<Vec<_>>()
    };
    let (arguments, env, required) = (
        words(&["--input=gen/data.bin", "-v"]),
        words(&["LD_LIBRARY_PATH=/b/lib:/b/more", "FLAG"]),
        words(&["/tmp/stamp"]),
    );
    let found = super::named::candidates(&arguments, &env, &required);
    assert_eq!(
        found,
        [
            "--input=gen/data.bin",
            "gen/data.bin",
            "-v",
            "/b/lib",
            "/b/more",
            "/tmp/stamp"
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_path_is_named_by_where_it_lies_and_a_climb_to_nothing_is_unsure() {
    use super::places::{Places, Spot};
    let home = tempfile::tempdir().expect("a folder");
    let (all, root, outside) = (
        home.path().join("all"),
        home.path().join("root"),
        home.path().join("out"),
    );
    let build = all.join("id/build");
    for dir in [&build, &root, &outside] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    std::os::unix::fs::symlink(&root, all.join("id").join(crate::sharing::paths::LINK))
        .expect("link");
    std::fs::write(root.join("fixture.txt"), "1").expect("write");
    let places = Places::new(&build, &root).expect("places");
    let through_link = all
        .join("id")
        .join(crate::sharing::paths::LINK)
        .join("fixture.txt");
    assert_eq!(
        places.name(&through_link),
        Ok(Spot::Inside("<checkout>/fixture.txt".to_owned()))
    );
    let climbs = build.join("../../../out");
    assert_eq!(
        places.name(&climbs),
        Ok(Spot::Outside(
            outside.canonicalize().unwrap().display().to_string()
        ))
    );
    assert!(
        places.name(&build.join("../gone/x")).is_err(),
        "not there, and climbs"
    );
    assert_eq!(
        places.name(&build.join("gone")),
        Ok(Spot::Inside("<build>/gone".to_owned()))
    );
}

#[cfg(unix)]
#[test]
fn a_changed_key_names_its_parts_and_the_files_of_its_folder() {
    use fastgate_reuse::program::{Facts, files};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    let dir = tempfile::tempdir().expect("a folder");
    let hash = |path: &std::path::Path| {
        std::fs::read(path)
            .ok()
            .map(|bytes| Sha256::digest(bytes).into())
    };
    std::fs::write(dir.path().join("data.txt"), "1").expect("write");
    let old = files(dir.path(), &|_| false, &hash).expect("files");
    std::fs::write(dir.path().join("key.psa_its"), "k").expect("write");
    let new = files(dir.path(), &|_| false, &hash).expect("files");
    let before = Facts {
        folder: old.digest(),
        ..Facts::default()
    };
    let after = Facts {
        folder: new.digest(),
        ..Facts::default()
    };
    let unchanged = before.clone();
    let folders = |files| BTreeMap::from([("<build>/tests".to_owned(), files)]);
    let pairs = [(&before, &after), (&unchanged, &unchanged)];
    let lines = super::changed::lines(
        super::changed::MEANWHILE,
        pairs.into_iter(),
        &folders(old),
        &folders(new),
    );
    assert_eq!(
        lines,
        [
            "kept no pass of 1 test(s) whose key changed while they ran: its working folder (1)",
            "<build>/tests changed while the tests ran: key.psa_its",
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_run_names_eight_changed_files_and_folders_and_counts_the_rest() {
    use fastgate_reuse::program::{Facts, Files, files};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::path::Path;
    let hash = |path: &Path| Some(Sha256::digest(path.to_string_lossy().as_bytes()).into());
    let empty = tempfile::tempdir().expect("temp");
    let full = tempfile::tempdir().expect("temp");
    for name in 0..10 {
        std::fs::write(full.path().join(name.to_string()), "").expect("write");
    }
    let old = files(empty.path(), &|_| false, &hash).expect("files");
    let new = files(full.path(), &|_| false, &hash).expect("files");
    let after = Facts {
        folder: new.digest(),
        ..Facts::default()
    };
    let folders = |files: Files| {
        let named = (0..10).map(|n| (format!("<build>/{n}"), files.clone()));
        named.collect::<BTreeMap<_, _>>()
    };
    let lines = super::changed::lines(
        super::changed::SINCE,
        [(&Facts::default(), &after)].into_iter(),
        &folders(old),
        &folders(new),
    );
    assert_eq!(lines.len(), 10, "{lines:#?}");
    assert_eq!(
        lines[1],
        "<build>/0 changed since the last run: 0, 1, 2, 3, 4, 5, 6, 7 and 2 more"
    );
    assert_eq!(
        lines[9],
        "2 more working folders changed since the last run"
    );
}

/// The middle name lies across two pieces, and the last one ends as another name does.
#[test]
fn a_name_is_found_wherever_it_stands_in_a_program() {
    use super::bytes::{ByteScanner, PIECE};
    let dir = tempfile::tempdir().expect("a folder");
    let inputs = [
        "data/first.txt",
        "data/across.txt",
        "data/n.txt",
        "data/absent.txt",
    ];
    let helpers = [("column.txt".to_owned(), "bin/column.txt".to_owned())];
    let mut bytes = b"first.txt".to_vec();
    bytes.resize(PIECE - 4, b'-');
    bytes.extend_from_slice(b"across.txt");
    bytes.resize(PIECE * 2 + 9, b'-');
    bytes.extend_from_slice(b"column.txt");
    let (full, empty) = (dir.path().join("full"), dir.path().join("empty"));
    std::fs::write(&full, bytes).expect("write");
    std::fs::write(&empty, "").expect("write");
    let gone = dir.path().join("gone");
    let scanner = || ByteScanner::new(dir.path(), inputs.map(str::to_owned), &helpers);
    let first = scanner();
    first.look(
        [([1; 32], &*full), ([2; 32], &*empty), ([3; 32], &*gone)],
        2,
    );
    let of = |names: &[&str]| {
        names
            .iter()
            .map(|&name| name.to_owned())
            .collect::<Vec<_>>()
    };
    let hits = Some((
        of(&["data/across.txt", "data/first.txt", "data/n.txt"]),
        of(&["bin/column.txt"]),
    ));
    assert_eq!(first.matched([1; 32]), hits);
    assert_eq!(first.matched([2; 32]), Some((of(&[]), of(&[]))));
    assert_eq!(first.matched([3; 32]), None, "it cannot be read");
    first.save(dir.path());
    let later = scanner();
    later.look([([1; 32], &*gone)], 2);
    assert_eq!(later.matched([1; 32]), hits, "known by its digest");
}
