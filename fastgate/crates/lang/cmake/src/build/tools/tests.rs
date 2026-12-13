use super::*;

#[test]
fn only_a_compiler_by_its_name_and_its_start_is_one() {
    let dir = tempfile::tempdir().expect("a folder");
    for (name, text, expected) in [
        ("x86_64-linux-gnu-gcc-15", "\u{7f}ELF", true),
        ("clang-22", "\u{7f}ELF", true),
        ("ccache", "\u{7f}ELF", false),
        ("gcc", "#!/bin/sh\n", false),
        ("g++", "", false),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, text).expect("a program");
        assert_eq!(is_itself(&path), expected, "{name}");
    }
    assert!(!is_itself(&dir.path().join("gone-gcc")));
}

#[test]
fn a_cache_gives_each_entry_and_the_compilers() {
    let dir = tempfile::tempdir().expect("a folder");
    let compiler = dir.path().join("cc");
    std::fs::write(&compiler, "").expect("a compiler");
    let text = format!(
        "# a note\n//Help: x=y\nA:STRING=1=2\nCMAKE_C_COMPILER:FILEPATH={0}\n\
         CMAKE_C_COMPILER_AR:FILEPATH={0}\nCMAKE_CXX_COMPILER:FILEPATH=NOTFOUND\n",
        compiler.display()
    );
    std::fs::write(dir.path().join("CMakeCache.txt"), text).expect("a cache");
    let entries = cache(dir.path()).expect("the cache");
    assert_eq!(entries["A"], "1=2");
    assert_eq!(compilers(&entries), [compiler]);
    assert!(cache(&dir.path().join("none")).is_err());
}
