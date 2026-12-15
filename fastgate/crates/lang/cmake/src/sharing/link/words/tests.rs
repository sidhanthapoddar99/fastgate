use super::*;

fn call(words: &str) -> Result<Call, String> {
    let words: Vec<OsString> = words.split(' ').map(OsString::from).collect();
    read(&words)
}

#[test]
fn a_cmake_link_is_taken_with_its_libraries_and_folders() {
    let words = "-O3 -DNDEBUG -rdynamic CMakeFiles/t.dir/t.cc.o -o bin/t -Wl,-rpath,/x lib/liba.a -L/opt/lib -lz -l:libq.a -pthread";
    let call = call(words).expect("a link");
    assert_eq!(call.output, PathBuf::from("bin/t"));
    assert_eq!(call.folders, ["/opt/lib"]);
    assert_eq!(call.names, ["libz.so", "libz.a", "libq.a"]);
    assert_eq!(call.words.len(), words.split(' ').count());
}

#[test]
fn a_link_that_writes_or_reads_what_its_list_may_not_name_is_refused() {
    for words in [
        "a.o -o t -Wl,-Map=t.map",
        "a.o -o t -Wl,--version-script,v.map",
        "a.o -o t -fuse-ld=lld",
        "a.o -o t -flto",
        "a.o -o t @rsp",
        "a.o -o t -Xlinker -T",
        "-c a.cc -o a.o",
        "a.o -o t --frobnicate",
        "-o t",
        "a.o b.o",
    ] {
        assert!(call(words).is_err(), "{words}");
    }
}

#[test]
fn only_linker_options_known_to_read_and_write_nothing_else_are_taken() {
    for option in [
        "-Wl,--as-needed",
        "-Wl,-rpath,/x",
        "-Wl,-z,now",
        "-Wl,-znoexecstack",
        "-Wl,-O1",
        "-Wl,--build-id=sha1",
        "-Wl,--gc-sections,--no-undefined",
        "-Wl,-soname,libq.so.1",
    ] {
        assert!(call(&format!("a.o -o t {option}")).is_ok(), "{option}");
    }
    for option in [
        "-Wl,--build-id=uuid",
        "-Wl,--retain-symbols-file,keep.txt",
        "-Wl,--just-symbols=s.o",
        "-Wl,-R,s.o",
        "-Wl,--symbol-ordering-file=o.txt",
        "-Wl,-Map=t.map",
        "-Wl,--frobnicate",
        "-Wl,-rpath",
        "-Wl,--as-needed,--trace",
    ] {
        assert!(call(&format!("a.o -o t {option}")).is_err(), "{option}");
    }
}

#[test]
fn a_link_gives_the_folders_its_rpath_words_name_and_refuses_what_it_cannot_follow() {
    let words = "a.o -o t -Wl,-rpath-link,/l1:/l2 -Wl,-rpath,/r -Wl,--rpath=/s -Wl,-rpath=:/t";
    let taken = call(words).expect("a link");
    assert_eq!(taken.loader, ["/l1", "/l2", "/r", "/s", ".", "/t"]);
    for words in [
        "a.o -o t -Wl,-rpath,$ORIGIN/lib",
        "a.o -o t -Wl,-rpath-link,${ORIGIN}",
        "a.o -o t script.lds",
        "a.o -o t notes.txt",
        "a.o -o t --target=aarch64-linux-gnu",
    ] {
        assert!(call(words).is_err(), "{words}");
    }
    let files = "a.o b.obj -o t lib/x.a /usr/lib/libz.so.1.3 libq.so";
    assert!(call(files).is_ok(), "{files}");
}
