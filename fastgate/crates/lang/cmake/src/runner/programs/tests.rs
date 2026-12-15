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
