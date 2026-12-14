use super::*;

/// Settings as `go env -json` prints them, with `own` in them.
fn settings(own: &[(&str, &str)]) -> Result<Settings, String> {
    let mut all = BTreeMap::from([("GOOS", "linux"), ("GOCACHE", "/cache"), ("CC", "gcc")]);
    all.extend(own.iter().copied());
    Settings::read(&serde_json::to_string(&all).expect("text"))
}

fn found(printed: &str) -> Result<PassInputs, String> {
    let mut found = PassInputs::default();
    own(printed, None, &mut found).map(|()| found)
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
