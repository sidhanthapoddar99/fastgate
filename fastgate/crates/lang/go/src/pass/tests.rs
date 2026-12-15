use super::*;

/// Settings as `go env -json` prints them, with `own` in them.
fn settings(own: &[(&str, &str)]) -> Result<Settings, String> {
    let mut all = BTreeMap::from([("GOOS", "linux"), ("GOCACHE", "/cache"), ("CC", "gcc")]);
    all.extend(own.iter().copied());
    Settings::read(&serde_json::to_string(&all).expect("text"))
}

fn found(printed: &str) -> Result<PassInputs, String> {
    let mut found = PassInputs::default();
    own(listed::read(printed)?, (None, Vec::new()), &mut found).map(|()| found)
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

#[test]
fn a_setting_is_a_fact_and_the_place_of_go_s_files_is_not() {
    let (_, fact) = settings(&[("GOFLAGS", "-race")]).expect("read").fact();
    assert_eq!(fact, "CC=gcc\nGOFLAGS=-race\nGOOS=linux");
}

#[test]
fn a_flag_that_names_files_elsewhere_gives_no_key() {
    for flag in ["-modfile=/other/go.mod", "-race -overlay=x.json"] {
        let why = settings(&[("GOFLAGS", flag)]).err();
        assert!(
            why.is_some_and(|why| why.contains("no key holds")),
            "{flag}"
        );
    }
}

#[test]
fn the_c_compilers_count_only_where_go_calls_them() {
    let named = |cgo| {
        let settings = settings(&[("CGO_ENABLED", cgo), ("CXX", "g++")]).expect("read");
        settings.compilers().map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(named("1"), ["gcc", "g++"]);
    assert!(named("0").is_empty());
}

#[test]
fn only_the_modules_a_person_can_edit_are_folders_and_name_their_files() {
    let printed = r#"
{"ImportPath":"fmt","Dir":"/go/src/fmt","Standard":true,"GoFiles":["print.go"]}
{"ImportPath":"x/a","Name":"a","Dir":"/w/a","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["a.go"],"EmbedFiles":["dist/app.js"]}
{"ImportPath":"x/a.test","Name":"main","Dir":"/w/a","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["/cache/b001/_testmain.go"]}
{"ImportPath":"far","Name":"far","Dir":"/far/p","Module":{"Dir":"/far","Version":"v1.0.0",
 "Replace":{"Path":"../far","Dir":"/far"}},"GoFiles":["far.go"],"HFiles":["far.h"]}
{"ImportPath":"lib","Name":"lib","Dir":"/mod/lib@v1","Module":{"Dir":"/mod/lib@v1",
 "Version":"v1.0.0"},"GoFiles":["lib.go"]}
"#;
    let found = found(printed).expect("read");
    assert_eq!(found.folders, paths(&["/far", "/w"]));
    assert_eq!(found.packages, paths(&["/far/p", "/w/a"]));
    let files = [
        "/far/p/far.go",
        "/far/p/far.h",
        "/w/a/a.go",
        "/w/a/dist/app.js",
    ];
    assert_eq!(found.files, paths(&files));
}

/// A `go.work`, or another module that it names, decides these without a change in any own file.
#[test]
fn the_release_of_each_other_module_is_a_fact() {
    let modules = |version: &str, replace: &str| {
        let own = r#"{"ImportPath":"x/a","Name":"a","Dir":"/w/a","Module":{"Main":true,"Dir":"/w"},"GoFiles":["a.go"]}"#;
        let lib = format!(
            r#"{{"ImportPath":"lib","Name":"lib","Dir":"/mod/lib","Module":{{"Path":"lib","Dir":"/mod/lib","Version":"{version}"{replace}}},"GoFiles":["lib.go"]}}"#
        );
        let found = found(&format!("{own}\n{lib}")).expect("read");
        let fact = found.facts.into_iter().find(|(name, _)| name == "modules");
        fact.expect("the modules").1
    };
    let by = r#","Replace":{"Path":"fork","Dir":"/mod/fork","Version":"v1.5.0"}"#;
    assert_eq!(modules("v1.0.0", ""), "lib@v1.0.0");
    assert_eq!(modules("v1.1.0", by), "lib@v1.1.0 => fork@v1.5.0");
}

#[test]
fn what_go_does_not_say_gives_no_key() {
    let private =
        r#"{"Name":"a","Dir":"/w","Module":{"Main":true,"Dir":"/w"},"EmbedFiles":[".env"]}"#;
    for printed in ["", "no packages", r#"{"Dir":"/w","GoFiles":1}"#, private] {
        assert!(found(printed).is_err(), "{printed}");
    }
}

/// Only the list of packages is kept from before a run's commands to after them, and what settles
/// it are the very questions of Go's release and settings that a key asks beside it.
#[test]
fn the_list_is_settled_by_the_release_and_the_settings_that_a_key_asks() {
    use fastgate_workspace::config::{Find, LoadOptions, load};
    use std::sync::Mutex;
    let dir = tempfile::tempdir().expect("project");
    let path = dir.path().join("fastgate.toml");
    std::fs::write(&path, "[target.go]\nrunner = 'go'\n").expect("config");
    let loaded = load(&LoadOptions::files_only(Find::File(path))).expect("loads");
    let asked = Mutex::new(Vec::new());
    let ask = |query: &ToolQuery| {
        asked.lock().expect("asked").push(query.clone());
        Err("not here".to_owned())
    };
    assert!(inputs(&loaded.root, &loaded.config.runs["go"], &ask).is_err());
    let mut asked = asked.into_inner().expect("asked");
    asked.sort();
    let list = asked.iter().find(|query| query.args[0] == "list");
    let list = list.expect("the list is asked").clone();
    let mut settled: Vec<_> = settled_by(&list).into_iter().map(|by| by.query).collect();
    settled.push(list);
    settled.sort();
    assert_eq!(settled, asked);
    let others = asked.iter().filter(|query| query.args[0] != "list");
    for other in others {
        assert!(settled_by(other).is_empty(), "{other:?}");
    }
}

/// A setting that names a new temporary folder each time does not count, and every other does.
#[test]
fn the_settings_count_as_the_key_holds_them() {
    let list = query(Path::new("/w"), "go", &["list"]);
    let settings = &settled_by(&list)[1];
    assert_eq!(settings.query.args, SETTINGS);
    let printed = |flags: &str, os: &str| {
        let all = BTreeMap::from([("GOGCCFLAGS", flags), ("GOOS", os)]);
        serde_json::to_string(&all).expect("text")
    };
    let counted = |flags, os| (settings.counted)(&printed(flags, os));
    assert_eq!(
        counted("-f=/tmp/go-build1", "linux"),
        counted("-f=/tmp/go-build2", "linux")
    );
    assert_ne!(
        counted("-f=/tmp/go-build1", "linux"),
        counted("-f=/tmp/go-build1", "darwin")
    );
}

/// The files that name the main modules are those that the list rests on, wherever they lie.
#[test]
fn the_list_rests_on_the_files_that_name_the_modules() {
    let list = query(Path::new("/w"), "go", &["list"]);
    let [release, settings] = &settled_by(&list)[..] else {
        panic!("two questions settle the list");
    };
    assert_eq!((release.rests_on)("go version go1.27.4"), Some(Vec::new()));
    let printed = |module: &str, work: &str| {
        let all = BTreeMap::from([("GOMOD", module), ("GOWORK", work)]);
        serde_json::to_string(&all).expect("text")
    };
    let named = |module, work| (settings.rests_on)(&printed(module, work));
    assert_eq!(named("/w/go.mod", ""), Some(paths(&["/w/go.mod"])));
    let both = Some(paths(&["/w/go.mod", "/far/go.work"]));
    assert_eq!(named("/w/go.mod", "/far/go.work"), both);
    assert_eq!(named("/w/go.mod", "off"), Some(paths(&["/w/go.mod"])));
    assert_eq!((settings.rests_on)("not settings"), None);
}

#[test]
fn a_package_whose_code_can_include_any_file_needs_its_own_entry() {
    let printed = r#"
{"ImportPath":"x/c","Name":"c","Dir":"/w/c","Module":{"Main":true,"Dir":"/w"},"CgoFiles":["c.go"]}
{"ImportPath":"x/c [x/c.test]","Name":"c","Dir":"/w/c","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["c_test.go"],"CgoFiles":["c.go"]}
{"ImportPath":"x/s","Name":"s","Dir":"/w/s","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["s.go"],"SFiles":["s_amd64.s"]}
{"ImportPath":"x/plain","Name":"plain","Dir":"/w/plain","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["p.go"],"CgoFiles":[],"EmbedFiles":["data.txt"]}
{"ImportPath":"lib","Name":"lib","Dir":"/mod/lib","Module":{"Dir":"/mod/lib","Version":"v1.0.0"},
 "CgoFiles":["lib.go"]}
"#;
    let found = found(printed).expect("read");
    assert_eq!(found.promised, ["x/c", "x/s"]);
}

#[test]
fn each_module_s_go_mod_and_the_vendored_code_count() {
    let printed = r#"
{"ImportPath":"x/a","Name":"a","Dir":"/w/a","Module":{"Main":true,"Dir":"/w","GoMod":"/w/go.mod"},
 "GoFiles":["a.go"]}
{"ImportPath":"lib","Name":"lib","Dir":"/w/vendor/lib","Module":{"Path":"lib","Version":"v1.0.0"},
 "GoFiles":["lib.go"]}
"#;
    let mut found = PassInputs::default();
    let vendor = Some(PathBuf::from("/w/vendor/modules.txt"));
    let beside = paths(&["/w/go.work"]);
    own(
        listed::read(printed).expect("listed"),
        (vendor, beside),
        &mut found,
    )
    .expect("read");
    assert_eq!(found.folders, paths(&["/w"]));
    assert_eq!(found.packages, paths(&["/w/a", "/w/vendor"]));
    let files = [
        "/w/a/a.go",
        "/w/go.mod",
        "/w/go.work",
        "/w/vendor/modules.txt",
    ];
    assert_eq!(found.files, paths(&files));
}

#[test]
fn a_program_around_go_s_tools_or_tests_leaves_nothing_to_narrow_by() {
    let unlisted = |flags: &str| {
        let read = settings(&[("GOFLAGS", flags)]).expect("read");
        read.unlisted()
    };
    assert_eq!(unlisted("-race -count=1"), None);
    for flags in ["-toolexec=/bin/wrap", "-race -exec=./run.sh"] {
        let why = unlisted(flags).unwrap_or_default();
        assert!(why.contains("can read files that no tool names"), "{flags}");
    }
}

#[test]
fn the_workspace_file_and_its_sums_count_where_go_reads_them() {
    let folder = tempfile::tempdir().expect("folder");
    let work = folder.path().join("go.work");
    std::fs::write(&work, "go 1.24\n").expect("go.work");
    let named = |value: &str| {
        let read = settings(&[("GOWORK", value)]).expect("read");
        read.work()
    };
    let shown = work.to_str().expect("a plain path");
    assert_eq!(named(shown), std::slice::from_ref(&work));
    std::fs::write(folder.path().join("go.work.sum"), "").expect("sums");
    assert_eq!(named(shown), [work, folder.path().join("go.work.sum")]);
    assert!(named("off").is_empty());
    assert!(named("").is_empty());
}

#[test]
fn a_flag_that_may_name_a_file_or_is_no_flag_leaves_nothing_to_narrow_by() {
    let unlisted = |flags: &str| settings(&[("GOFLAGS", flags)]).expect("read").unlisted();
    for plain in [
        "-race -count=1 -tags=a,b -mod=vendor",
        "'-run=^A B$' -test.short -pgo=auto",
    ] {
        assert_eq!(unlisted(plain), None, "{plain}");
    }
    for flags in [
        "-gcflags=-I=/inc",
        "-coverpkg=./...",
        "-asmflags=-I.",
        "-race stray",
        "-pgo",
    ] {
        assert!(unlisted(flags).is_some(), "{flags}");
    }
}

#[test]
fn a_profile_that_pgo_names_counts_and_one_that_is_no_file_cannot() {
    let folder = tempfile::tempdir().expect("folder");
    std::fs::write(folder.path().join("cpu.pprof"), "").expect("profile");
    let profile = |flags: &str| {
        let read = settings(&[("GOFLAGS", flags)]).expect("read");
        read.profile(folder.path())
    };
    assert_eq!(profile("-pgo=off"), Ok(None));
    assert_eq!(profile("-pgo=auto"), Ok(None));
    assert_eq!(
        profile("-pgo=cpu.pprof"),
        Ok(Some(folder.path().join("cpu.pprof")))
    );
    assert!(profile("-pgo=gone.pprof").is_err());
}

#[test]
fn a_flag_that_stamps_the_git_state_gives_no_key() {
    for off in [
        "-buildvcs=false",
        "-buildvcs=auto",
        "-buildvcs=",
        "-buildvcs=0",
        "-race",
    ] {
        assert!(settings(&[("GOFLAGS", off)]).is_ok(), "{off}");
    }
    for on in [
        "-buildvcs",
        "-buildvcs=true",
        "-buildvcs=1",
        "-buildvcs=T",
        "-buildvcs=maybe",
    ] {
        let why = settings(&[("GOFLAGS", on)]).err();
        assert!(why.is_some_and(|why| why.contains("Git state")), "{on}");
    }
}

#[test]
fn c_code_that_is_not_the_person_s_own_leaves_nothing_to_narrow_by_where_it_can_read_the_checkout()
{
    let released = r#"{"ImportPath":"dep","Name":"dep","Dir":"/mod/dep@v1","Module":{"Dir":"/mod/dep@v1","Version":"v1.0.0"},"CgoFiles":["dep.go"]}"#;
    let standard = r#"{"ImportPath":"runtime/cgo","Name":"cgo","Dir":"/go/src/runtime/cgo","Standard":true,"CgoFiles":["cgo.go"]}"#;
    let defaults = [
        ("CGO_CFLAGS", "-O2 -g"),
        ("CGO_CPPFLAGS", ""),
        ("CGO_CXXFLAGS", "-O2 -g"),
        ("CGO_FFLAGS", "-O2 -g"),
        ("CGO_LDFLAGS", "-O2 -g"),
    ];
    let why = |printed: &str, own: &[(&str, &str)]| {
        let mut all = defaults.to_vec();
        all.extend(own.iter().copied());
        let read = settings(&all).expect("read");
        let env = BTreeMap::from([("CPATH".to_owned(), String::new())]);
        foreign_c(&listed::read(printed).expect("listed"), &read, &env)
    };
    assert!(why(released, &[]).is_some_and(|why| why.contains("`dep` uses cgo")));
    assert_eq!(why(standard, &[]), None);
    let flags = why(standard, &[("CGO_CFLAGS", "-I/w/include")]);
    assert!(flags.is_some_and(|why| why.contains("CGO_CFLAGS")));
}

#[test]
fn each_word_of_a_c_compiler_that_names_a_program_counts_by_content() {
    let folder = tempfile::tempdir().expect("folder");
    let tools = folder.path().join("my tools");
    std::fs::create_dir_all(&tools).expect("tools");
    for name in ["wrap", "mycc"] {
        std::fs::write(tools.join(name), "#!/bin/sh\n").expect("script");
    }
    let read = settings(&[
        ("CGO_ENABLED", "1"),
        ("CC", "wrap mycc -m64"),
        ("CXX", "'my tools/wrap' -x"),
    ])
    .expect("read");
    let asked = |_: &str, _: &[&str]| Ok(String::new());
    let mut facts = Vec::new();
    let found = compilers(
        &read,
        (folder.path(), tools.as_os_str()),
        &asked,
        &mut facts,
    );
    let real = |name: &str| fastgate_base::path::canonical(tools.join(name)).expect("real");
    assert_eq!(found, [real("wrap"), real("mycc"), real("wrap")]);
}
