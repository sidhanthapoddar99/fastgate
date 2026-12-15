use super::*;

fn words(text: &str) -> Vec<OsString> {
    text.split(' ').map(OsString::from).collect()
}

const FOLDER: &str = "/home/u/cmake/abc";

fn call(text: &str) -> Result<Call, String> {
    read(
        &words(text),
        Path::new(FOLDER),
        &Path::new(FOLDER).join("build"),
        false,
    )
}

#[test]
fn a_cmake_compile_gets_relative_paths_below_its_folder() {
    let call = call(
        "-DX=1 -I/home/u/cmake/abc/fastgate-checkout/include -isystem /usr/include/x -O2 \
         -std=gnu++17 -MD -MT CMakeFiles/l.dir/a.cpp.o -MF CMakeFiles/l.dir/a.cpp.o.d \
         -o CMakeFiles/l.dir/a.cpp.o -c /home/u/cmake/abc/fastgate-checkout/src/a.cpp",
    )
    .expect("a compile");
    assert_eq!(call.source, Path::new("../fastgate-checkout/src/a.cpp"));
    assert_eq!(
        call.folders,
        ["../fastgate-checkout/include", "/usr/include/x"]
    );
    assert_eq!(call.lang, Some(Lang::Cxx));
    assert_eq!(call.list, Path::new("CMakeFiles/l.dir/a.cpp.o.d"));
    assert!(!call.keyed.iter().any(|word| word.contains("a.cpp.o.d")));
    assert!(
        !call
            .words
            .iter()
            .any(|word| word.to_string_lossy().contains(FOLDER))
    );
    assert_eq!(call.probe, ["-std=gnu++17"]);
    assert!(!call.debug);
}

#[test]
fn two_worktrees_give_the_compiler_the_same_words() {
    let in_folder = |folder: &str| {
        let text = format!(
            "-I{folder}/fastgate-checkout -MD -MT a.o -MF a.o.d -o a.o -c {folder}/fastgate-checkout/absl/log/a.cc"
        );
        let cwd = Path::new(folder).join("build");
        read(&words(&text), Path::new(folder), &cwd, false).expect("a compile")
    };
    let (one, two) = (in_folder("/h/cmake/aaa"), in_folder("/h/cmake/bbb"));
    assert_eq!(one.words, two.words);
    assert_eq!(one.keyed, two.keyed);
}

#[test]
fn a_source_that_names_its_own_path_keeps_every_path_whole() {
    let text = format!("-MD -MF a.d -o a.o -c {FOLDER}/fastgate-checkout/a.c");
    let cwd = Path::new(FOLDER).join("build");
    let call = read(&words(&text), Path::new(FOLDER), &cwd, true).expect("a compile");
    assert_eq!(call.source, Path::new(FOLDER).join("fastgate-checkout/a.c"));
}

#[test]
fn the_cache_takes_only_the_calls_it_understands() {
    let tail = "-MD -MF a.d -o a.o -c a.c";
    for refused in [
        "-E",
        "-S",
        "-MMD",
        "-include x.h",
        "-fprofile-arcs",
        "-flto",
        "-fplugin=x.so",
        "-save-temps",
        "@rsp",
        "-Xclang -foo",
        "-fdebug-prefix-map=/a=/b",
        "-gsplit-dwarf",
        "-fstack-usage",
        "-ftime-trace",
        "--unknown",
        "-Wa,-adhln=x",
        "-Wp,-MD,x",
        "-fsanitize-ignorelist=x",
        "-dM",
        "-zfoo",
        "-x assembler",
    ] {
        assert!(call(&format!("{refused} {tail}")).is_err(), "{refused}");
    }
    for taken in [
        "-O3 -DNDEBUG",
        "-Wall -Wextra -Werror",
        "-fPIC",
        "-pthread",
        "-std=c99",
        "-march=native",
        "-fsanitize=address",
        "-Wa,--noexecstack",
        "--param=max-inline-insns-single=100",
        "-x c",
        "-g -O0",
    ] {
        assert!(call(&format!("{taken} {tail}")).is_ok(), "{taken}");
    }
    for broken in [
        "-o a.o -c a.c",
        "-MD -MF a.d -c a.c",
        "-MD -MF a.d -o a.o a.c",
        "-MD -MF a.d -o a.o -c a.c b.c",
        "-MD -MF a.d -o a.o -c a.s",
    ] {
        assert!(call(broken).is_err(), "{broken}");
    }
}

#[test]
fn debug_information_marks_the_call() {
    assert!(
        call("-g -MD -MF a.d -o a.o -c a.c")
            .expect("a compile")
            .debug
    );
    assert!(
        !call("-g0 -MD -MF a.d -o a.o -c a.c")
            .expect("a compile")
            .debug
    );
}

#[test]
fn a_path_becomes_relative_only_below_the_folder() {
    let folder = Path::new("/f");
    let cwd = Path::new("/f/build/sub");
    assert_eq!(relative("/f/src/a.c", folder, cwd), "../../src/a.c");
    assert_eq!(relative("/f/build/sub", folder, cwd), ".");
    assert_eq!(relative("/usr/include", folder, cwd), "/usr/include");
    assert_eq!(relative("/f/../g/a.c", folder, cwd), "/f/../g/a.c");
    assert_eq!(
        relative("/f/src/a.c", folder, Path::new("/elsewhere")),
        "/f/src/a.c"
    );
}

#[test]
fn a_word_that_writes_beside_the_object_or_reads_a_file_it_does_not_list_is_refused() {
    let base = "-MD -MF a.o.d -o a.o -c /src/a.cpp";
    for word in [
        "-gsplit-dwarf=split",
        "-gsplit-dwarf=single",
        "-gmodules",
        "-fpass-plugin=./pass.so",
        "-fembed-dir=data",
        "-fprebuilt-module-path=mods",
        "-fcs-profile-generate",
        "-fsample-profile=p.prof",
        "-fmemory-profile",
        "-fxray-always-instrument=x.txt",
        "-fbasic-block-sections=list=l.txt",
        "-fdeps-file=a.ddi",
        "-fproc-stat-report=r.txt",
        "-fsomething-new=value",
        "-I-",
        "-mllvm",
    ] {
        assert!(call(&format!("{word} {base}")).is_err(), "{word}");
    }
    for word in [
        "-fvisibility=hidden",
        "-fdiagnostics-color=always",
        "-fsanitize=address",
        "-fno-sanitize=vptr",
        "-ftemplate-depth=1024",
        "-fPIC",
        "-fno-exceptions",
    ] {
        assert!(call(&format!("{word} {base}")).is_ok(), "{word}");
    }
}
