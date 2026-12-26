use super::super::facts::interpreter;
use super::super::loader::{LIST, read};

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
fn a_program_s_loader_is_read_from_its_first_bytes_and_else_from_the_whole_file() {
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
    let own = std::env::current_exe().expect("this test's program");
    let loader = interpreter(&own).expect("its headers").expect("a loader");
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
