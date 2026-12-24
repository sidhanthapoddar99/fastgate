use super::facts::cmake_own;
use super::loader::read;

#[test]
fn the_loader_s_list_names_each_library_by_its_path() {
    let said = "== /b/tests/test_a\n\
        \tlinux-vdso.so.1 (0x00007ffd)\n\
        \tlibm.so.6 => /lib/x86_64-linux-gnu/libm.so.6 (0x00007f01)\n\
        \tlibown.so => /b/lib/libown.so (0x00007f02)\n\
        \t/lib64/ld-linux-x86-64.so.2 (0x00007f03)\n\
        == /b/tests/test_b\n\
        \tlibgone.so => not found\n\
        \tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f04)\n\
        == /b/tests/test_c\n\
        !! 127\n";
    let found = read(said);
    assert_eq!(
        found["/b/tests/test_a"],
        Ok(vec![
            "/lib/x86_64-linux-gnu/libm.so.6".to_owned(),
            "/b/lib/libown.so".to_owned(),
            "/lib64/ld-linux-x86-64.so.2".to_owned(),
        ])
    );
    assert!(
        found["/b/tests/test_b"]
            .as_ref()
            .is_err_and(|why| why.contains("libgone.so"))
    );
    assert!(found["/b/tests/test_c"].is_err());
    assert!(
        !found.contains_key("/b/tests/test_d"),
        "a program the loader was not asked of"
    );
}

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
fn a_library_the_loader_finds_by_a_path_that_is_not_whole_keeps_no_pass() {
    let said = "== /b/tests/test_a\n\
        \tlibfoo.so => ../lib/libfoo.so (0x00007f01)\n\
        == /b/tests/test_b\n\
        \tlinux-vdso.so.1 =>  (0x00007ffd)\n\
        \tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f04)\n\
        == /b/tests/test_c\n\
        \tstatically linked\n\
        == /b/tests/test_d\n\
        \tlibhook.so (0x00007f05)\n";
    let found = read(said);
    assert!(
        found["/b/tests/test_a"]
            .as_ref()
            .is_err_and(|why| why.contains("../lib/libfoo.so"))
    );
    assert_eq!(
        found["/b/tests/test_b"],
        Ok(vec!["/lib/x86_64-linux-gnu/libc.so.6".to_owned()])
    );
    assert!(
        found["/b/tests/test_c"].is_err(),
        "a line fastgate cannot read"
    );
    assert!(
        found["/b/tests/test_d"].is_err(),
        "a library with no whole path"
    );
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
    use std::collections::BTreeMap;
    let dir = tempfile::tempdir().expect("a folder");
    use sha2::{Digest, Sha256};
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

#[test]
fn a_program_s_loader_is_read_from_its_first_bytes_and_else_from_the_whole_file() {
    use super::facts::interpreter;
    use crate::sharing::link::elf;
    let own = std::env::current_exe().expect("this test's program");
    let whole = elf::interpreter(&std::fs::read(&own).expect("its bytes"));
    assert_eq!(interpreter(&own), whole);
    assert!(matches!(whole, Ok(Some(_))), "{whole:?}");
    // An ELF file whose one header, and the loader it names, lie a mebibyte in.
    let far: usize = 1 << 20;
    let mut bytes = vec![0u8; far + 120];
    bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
    bytes[32..40].copy_from_slice(&(far as u64).to_le_bytes());
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
    bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
    bytes[far..far + 4].copy_from_slice(&3u32.to_le_bytes());
    bytes[far + 8..far + 16].copy_from_slice(&(far as u64 + 64).to_le_bytes());
    bytes[far + 64..far + 80].copy_from_slice(b"/lib/ld-far.so\0\0");
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("far");
    std::fs::write(&path, &bytes).expect("a program");
    assert_eq!(interpreter(&path), Ok(Some("/lib/ld-far.so".to_owned())));
    std::fs::write(&path, "#!/bin/sh\n").expect("a script");
    assert_eq!(interpreter(&path), Ok(None));
    let gone = interpreter(&dir.path().join("gone")).expect_err("no program");
    assert!(gone.starts_with("its program cannot be read"), "{gone}");
}

#[test]
fn the_shell_asks_the_loader_alike_with_and_without_variables() {
    use super::loader::LIST;
    let own = std::env::current_exe().expect("this test's program");
    let loader = super::facts::interpreter(&own)
        .expect("its headers")
        .expect("a loader");
    let own = own.display().to_string();
    let ask = |words: &[&str]| {
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", LIST, "sh", "/", &loader])
            .args(words)
            .output()
            .expect("the shell");
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).expect("text")
    };
    let bare = ask(&["0", &own, "/no/such/program"]);
    let set = ask(&["1", "FG_UNUSED=1", &own, "/no/such/program"]);
    // The two differ only in the addresses the loader picked.
    let said = read(&bare);
    assert_eq!(said, read(&set));
    assert!(
        matches!(said.get(&own), Some(Ok(libraries)) if !libraries.is_empty()),
        "{bare}"
    );
    assert!(
        matches!(said.get("/no/such/program"), Some(Err(_))),
        "{bare}"
    );
}
