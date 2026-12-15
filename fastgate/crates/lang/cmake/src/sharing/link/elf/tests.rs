use super::*;
use std::process::Command;

#[test]
fn a_library_gives_the_folders_its_runpath_names() {
    let works = Command::new("gcc").arg("--version").output();
    if !works.is_ok_and(|out| out.status.success()) {
        eprintln!("ignored: `gcc` is not installed here");
        return;
    }
    let dir = tempfile::tempdir().expect("a folder");
    std::fs::write(dir.path().join("a.c"), "int a(void) { return 1; }\n").expect("a source");
    for (flags, words) in [
        (
            &["-Wl,-rpath,$ORIGIN/x:/y", "-Wl,--enable-new-dtags"][..],
            &["$ORIGIN/x", "/y"][..],
        ),
        (&["-Wl,-rpath,/z", "-Wl,--disable-new-dtags"], &["/z"]),
        (&[], &[]),
    ] {
        let made = Command::new("gcc")
            .args(["-shared", "-fPIC", "-o", "liba.so", "a.c"])
            .args(flags)
            .current_dir(dir.path())
            .status();
        assert!(made.expect("gcc").success());
        let bytes = std::fs::read(dir.path().join("liba.so")).expect("the library");
        assert_eq!(
            runpaths(&bytes),
            Ok(words.iter().map(|word| word.to_string()).collect())
        );
        // A library that is cut off is no answer.
        assert!(runpaths(&bytes[..64]).is_err() || words.is_empty());
    }
}

#[test]
fn a_file_that_is_no_elf_library_names_no_folder() {
    assert_eq!(
        runpaths(b"/* GNU ld script */\nGROUP ( /lib/libc.so.6 )\n"),
        Ok(Vec::new())
    );
    assert_eq!(runpaths(b"!<arch>\n"), Ok(Vec::new()));
    assert!(runpaths(b"\x7fELF\x09").is_err());
}
