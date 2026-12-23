use super::*;

/// Settings as `go env -json` prints them, with `own` in them.
fn settings(own: &[(&str, &str)]) -> Result<Settings, String> {
    let mut all = BTreeMap::from([("GOOS", "linux"), ("GOCACHE", "/cache"), ("CC", "gcc")]);
    all.extend(own.iter().copied());
    Settings::read(&serde_json::to_string(&all).expect("text"))
}

fn found(printed: &str) -> Result<PassInputs, String> {
    let mut found = PassInputs::default();
    own(
        &listed::read(printed)?,
        (None, Vec::new()),
        &mut BTreeMap::new(),
        &mut found,
    )
    .map(|()| found)
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

#[test]
fn a_setting_is_a_fact_and_the_place_of_go_s_files_is_not() {
    let counted = settings(&[("GOFLAGS", "-race")]).expect("read").counted();
    assert_eq!(counted, "CC=gcc\nGOFLAGS=-race\nGOOS=linux");
}

/// A value can hold a line break, and then reads like the next setting.
#[test]
fn a_line_break_in_a_setting_never_reads_as_another_setting() {
    let counted = |own: &[(&str, &str)]| settings(own).expect("read").counted();
    let one = counted(&[("CGO_CFLAGS", "-g\nCGO_LDFLAGS=-L.")]);
    let two = counted(&[("CGO_CFLAGS", "-g"), ("CGO_LDFLAGS", "-L.")]);
    assert_ne!(one, two);
}

/// A setting can hold the credentials of a private proxy, and a path of the checkout.
#[test]
fn the_fact_of_the_settings_holds_no_value_and_is_alike_in_every_worktree() {
    let fact = |proxy: &str, root: &str| {
        let gomod = format!("{root}/go.mod");
        let read = settings(&[("GOPROXY", proxy), ("GOMOD", &gomod)]);
        read.expect("read").fact(Path::new(root))
    };
    let one = fact("https://user:s3cr3t@proxy", "/w/one");
    assert!(!format!("{one:?}").contains("s3cr3t"), "{one:?}");
    assert_eq!(one, fact("https://user:s3cr3t@proxy", "/w/two"));
    assert_ne!(one, fact("https://user:other@proxy", "/w/one"));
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
        let named = settings
            .compilers()
            .map(|(name, setting)| format!("{name}={setting}"));
        named.collect::<Vec<_>>()
    };
    assert_eq!(named("1"), ["CC=gcc", "CXX=g++"]);
    assert!(named("0").is_empty());
}

#[test]
fn only_the_modules_a_person_can_edit_are_folders_and_name_their_files() {
    let printed = r#"
{"ImportPath":"fmt","Dir":"/go/src/fmt","Standard":true,"GoFiles":["print.go"]}
{"ImportPath":"x/a","Name":"a","Dir":"/w/a","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["a.go"],"EmbedFiles":["dist/app.js"],
 "Imports":["fmt"],"TestImports":["testing"],"XTestImports":["far"]}
{"ImportPath":"x/a.test","Name":"main","Dir":"/w/a","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["/cache/b001/_testmain.go"],"Imports":["x/a"]}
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

#[test]
fn a_command_named_like_a_test_program_is_the_person_s_own() {
    // Only the program Go writes for `x/a` is left out: in `x/a`'s folder, from one file of its
    // cache. A command whose import path ends in `.test` is built from the person's files.
    let printed = r#"
{"ImportPath":"x/a","Name":"a","Dir":"/w/a","Module":{"Main":true,"Dir":"/w"},"GoFiles":["a.go"]}
{"ImportPath":"x/cmd/demo.test","Name":"main","Dir":"/w/cmd/demo.test",
 "Module":{"Main":true,"Dir":"/w"},"GoFiles":["main.go"]}
{"ImportPath":"x/a.test","Name":"main","Dir":"/w/b","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["/cache/b001/_testmain.go"]}
{"ImportPath":"x/c.test","Name":"main","Dir":"/w/c","Module":{"Main":true,"Dir":"/w"},
 "GoFiles":["/cache/b002/_testmain.go"]}
"#;
    let listed = listed::read(printed).expect("read");
    let own: Vec<_> = listed.own.into_iter().map(|own| own.dir).collect();
    assert_eq!(own, paths(&["/w/a", "/w/cmd/demo.test", "/w/b", "/w/c"]));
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
        let fact = found.facts.iter().find(|fact| fact.name() == "modules");
        fact.expect("the modules").value().to_owned()
    };
    let by = r#","Replace":{"Path":"fork","Dir":"/mod/fork","Version":"v1.5.0"}"#;
    assert_eq!(modules("v1.0.0", ""), "lib@v1.0.0");
    assert_eq!(modules("v1.1.0", by), "lib@v1.1.0 => fork@v1.5.0");
}

#[test]
fn what_go_does_not_say_gives_no_key() {
    let private =
        r#"{"Name":"a","Dir":"/w","Module":{"Main":true,"Dir":"/w"},"EmbedFiles":[".env"]}"#;
    let broken = found(r#"{"Dir":"/w","GoFiles":1}"#).err();
    assert_eq!(
        broken.as_deref(),
        Some("`go list` gave a package's files in an unknown form")
    );
    for printed in ["", "no packages", private] {
        assert!(found(printed).is_err(), "{printed}");
    }
}

/// The Go target, whose programs get no more than its own variables.
fn go_run(loaded: &fastgate_workspace::config::Loaded) -> (&Run, &BTreeMap<String, String>) {
    let run = &loaded.config.runs["go"];
    (run, &run.env)
}

/// Only the list of packages is kept from before a run's commands to after them, and what settles
/// it are the very questions of Go's release and settings that a key asks beside it.
#[test]
fn the_list_is_settled_by_the_release_and_the_settings_that_a_key_asks() {
    use fastgate_workspace::config::{Find, LoadOptions, load};
    use std::sync::Mutex;
    let dir = tempfile::tempdir().expect("project");
    let path = dir.path().join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(&path, crate::tests::GO_PROJECT)
        .expect("config");
    let loaded = load(&LoadOptions::files_only(Find::File(path))).expect("loads");
    let asked = Mutex::new(Vec::new());
    let ask = |query: &ToolQuery| {
        asked.lock().expect("asked").push(query.clone());
        Err("not here".to_owned())
    };
    assert!(inputs(&loaded.root, go_run(&loaded), &ask).is_err());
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
    let list = ToolQuery::new("go", ["list"], "/w");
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
    let list = ToolQuery::new("go", ["list"], "/w");
    let [release, settings] = &settled_by(&list)[..] else {
        panic!("two questions settle the list");
    };
    assert_eq!((release.rests_on)("go version go1.27.4"), Some(Vec::new()));
    let printed = |module: &str, work: &str| {
        let all = BTreeMap::from([("GOMOD", module), ("GOWORK", work)]);
        serde_json::to_string(&all).expect("text")
    };
    let named = |module, work| (settings.rests_on)(&printed(module, work));
    let plain_dir = tempfile::tempdir().expect("plain module dir");
    let plain_mod = plain_dir.path().join("go.mod");
    std::fs::write(&plain_mod, "module x\n\ngo 1.24\n").expect("plain go.mod");
    let plain_str = plain_mod.to_str().expect("utf8");
    assert_eq!(named(plain_str, ""), Some(vec![plain_mod.clone()]));
    let work = plain_dir.path().join("go.work");
    std::fs::write(&work, "go 1.24\n\nuse .\n").expect("go.work");
    let in_workspace = || named(plain_str, work.to_str().expect("utf8"));
    assert_eq!(in_workspace(), Some(vec![work.clone()]));
    let sums = plain_dir.path().join("go.work.sum");
    std::fs::write(&sums, "").expect("go.work.sum");
    assert_eq!(in_workspace(), Some(vec![work.clone()]), "Go's own file");
    assert_eq!(named("", ""), None, "no module cannot vouch for go list");
    assert_eq!(
        named("/dev/null", ""),
        None,
        "devnull GOMOD is outside a module"
    );
    assert_eq!(named(plain_str, "off"), Some(vec![plain_mod.clone()]));
    assert_eq!((settings.rests_on)("not settings"), None);

    // When `vendor/modules.txt` sits beside `go.mod`, it joins `rests_on` too.
    let dir = tempfile::tempdir().expect("module dir");
    let gomod = dir.path().join("go.mod");
    let vendor = dir.path().join("vendor/modules.txt");
    std::fs::write(&gomod, "module x\n").expect("go.mod");
    std::fs::create_dir_all(vendor.parent().expect("vendor")).expect("vendor dir");
    std::fs::write(&vendor, "# vendor\n").expect("modules.txt");
    assert_eq!(
        named(gomod.to_str().expect("utf8"), "off"),
        Some(vec![gomod.clone(), vendor])
    );

    // `module_files` returns the main `go.mod`, `go.sum` (when present), and `vendor/modules.txt`;
    // local directory replacements are decoded via Go's `go mod edit -json` in `settled_answer`.
    let sum_dir = tempfile::tempdir().expect("sum dir");
    let sum_mod = sum_dir.path().join("go.mod");
    let sum_file = sum_dir.path().join("go.sum");
    std::fs::write(&sum_mod, "module x\n\ngo 1.24\n").expect("go.mod");
    std::fs::write(&sum_file, "").expect("go.sum");
    assert_eq!(
        named(sum_mod.to_str().expect("utf8"), "off"),
        Some(vec![sum_mod, sum_file])
    );
}

#[test]
fn local_replace_manifests_uses_go_mod_edit_json_and_skips_plain_go_mod() {
    let mono = tempfile::tempdir().expect("monorepo dir");
    let app_dir = mono.path().join("app");
    let tools_dir = mono.path().join("tools");
    std::fs::create_dir_all(&app_dir).expect("app dir");
    std::fs::create_dir_all(&tools_dir).expect("tools dir");
    let plain_mod = app_dir.join("go.mod");
    std::fs::write(&plain_mod, "module x\n\ngo 1.24\n").expect("plain go.mod");
    let fail_ask = |_: &ToolQuery| -> Result<String, String> {
        panic!("go mod edit -json must not run when go.mod has no replace keyword")
    };
    let mut sums = BTreeMap::new();
    assert_eq!(
        gomod::local_replace_manifests(&plain_mod, &app_dir, &fail_ask, &mut sums),
        Ok(Vec::new())
    );

    let tools_mod = tools_dir.join("go.mod");
    let tools_sum = tools_dir.join("go.sum");
    std::fs::write(&tools_mod, "module example.org/tools\n\ngo 1.16\n").expect("tools go.mod");
    std::fs::write(&tools_sum, "").expect("tools go.sum");
    std::fs::write(
        &plain_mod,
        "module x\n\ngo 1.16\n\nreplace example.org/tools => \"../\\x74ools\"\n",
    )
    .expect("replace go.mod");
    let go_json = r#"{"Replace":[{"Old":{"Path":"example.org/tools"},"New":{"Path":"../tools"}},{"Old":{"Path":"example.org/v"},"New":{"Path":"example.org/v2","Version":"v2.0.0"}}]}"#;
    let mock_ask = |q: &ToolQuery| -> Result<String, String> {
        assert_eq!(q.program, "go");
        assert_eq!(&q.args[..3], &["mod", "edit", "-json"]);
        Ok(go_json.to_owned())
    };
    assert_eq!(
        gomod::local_replace_manifests(&plain_mod, &app_dir, &mock_ask, &mut sums),
        Ok(vec![tools_mod, tools_sum])
    );

    let bad_ask = |_: &ToolQuery| -> Result<String, String> { Err("go mod edit failed".into()) };
    assert!(gomod::local_replace_manifests(&plain_mod, &app_dir, &bad_ask, &mut sums).is_err());
}

/// The list of a workspace rests on the manifest of every module that `go.work` names, listed
/// packages or not, and on each folder that one of them or `go.work` puts in a module's place.
#[test]
fn a_workspace_s_list_rests_on_the_manifests_of_all_its_modules() {
    let dir = tempfile::tempdir().expect("workspace");
    let top = dir.path();
    let write = |path: &str, text: &str| {
        let path = top.join(path);
        std::fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        std::fs::write(path, text).expect("file");
    };
    write("go.work", "go 1.24\n");
    write("go.mod", "module x\n\ngo 1.24\n");
    write("tools/go.mod", "module t\n\nreplace y => ../y\n");
    write("tools/go.sum", "");
    let list = ToolQuery::new("go", ["list", "-deps", "-test", "./..."], top);
    let env_query = ToolQuery::new("go", SETTINGS, top);
    let at = |path: &str| top.join(path).to_str().expect("utf8").to_owned();
    let env = BTreeMap::from([("GOMOD", at("go.mod")), ("GOWORK", at("go.work"))]);
    let env_json = serde_json::to_string(&env).expect("json");
    let printed = format!(
        r#"{{"ImportPath":"x/a","Name":"a","Dir":"{w}/a","Module":{{"Main":true,"Dir":"{w}","GoMod":"{w}/go.mod"}},"GoFiles":["a.go"]}}"#,
        w = top.display(),
    );
    let ask = |asked: &ToolQuery| {
        match (asked.args[0].as_str(), &asked.args[3]) {
        ("work", file) if *file == at("go.work") => Ok(
            r#"{"Use":[{"DiskPath":"."},{"DiskPath":"./tools"}],"Replace":[{"Old":{"Path":"z"},"New":{"Path":"./z"}}]}"#
                .to_owned(),
        ),
        ("mod", file) if *file == at("tools/go.mod") => {
            Ok(r#"{"Replace":[{"Old":{"Path":"y"},"New":{"Path":"../y"}}]}"#.to_owned())
        }
        _ => Err(format!("unexpected question {asked:?}")),
    }
    };
    let settlers = [(&env_query, env_json.as_str())];
    let settled = settled_answer(&list, &printed, &settlers, &ask).expect("settled");
    for file in [
        "go.mod",
        "tools/go.mod",
        "tools/go.sum",
        "y/go.mod",
        "z/go.mod",
        "a/a.go",
    ] {
        assert!(
            settled.files.contains(&top.join(file)),
            "{file}: {:?}",
            settled.files
        );
    }
    assert!(settled.folders.contains(&top.join("tools")));
    assert!(settled.outputs.contains(&top.join("go.work.sum")));

    // Without Go's reading of the workspace, the list is asked again.
    let refused = |_: &ToolQuery| Err("no answer".to_owned());
    assert!(settled_answer(&list, &printed, &settlers, &refused).is_none());
}

#[test]
fn settled_answer_names_own_module_manifests_files_folders_and_outputs() {
    let dir = tempfile::tempdir().expect("settled dir");
    let gomod = dir.path().join("go.mod");
    std::fs::write(&gomod, "module x\n\ngo 1.24\n").expect("go.mod");
    let gomod_str = gomod.to_str().expect("utf8");
    let list = ToolQuery::new("go", ["list", "-deps", "-test", "./..."], dir.path());
    let env_query = ToolQuery::new("go", SETTINGS, dir.path());
    let env_json = serde_json::to_string(&BTreeMap::from([
        ("GOMOD", gomod_str),
        ("GOCACHE", "/tmp/gocache"),
        ("GOTMPDIR", "tmp-go"),
    ]))
    .expect("json");
    let printed = format!(
        r#"
{{"ImportPath":"x/a","Name":"a","Dir":"{w}/a","Module":{{"Main":true,"Dir":"{w}","GoMod":"{m}"}},"GoFiles":["a.go"],"EmbedFiles":["embed.txt"]}}
{{"ImportPath":"y/b","Name":"b","Dir":"/outside/b","Module":{{"Main":false,"Dir":"/outside","GoMod":"/outside/go.mod","Replace":{{"Dir":"/outside","GoMod":"/outside/go.mod"}}}},"GoFiles":["b.go"]}}
"#,
        w = dir.path().display(),
        m = gomod_str,
    );
    let no_ask = |_: &ToolQuery| -> Result<String, String> { Err("unexpected ask".into()) };
    let settled = settled_answer(&list, &printed, &[(&env_query, env_json.as_str())], &no_ask)
        .expect("settled");
    assert!(settled.files.contains(&gomod));
    assert!(settled.files.contains(&dir.path().join("a/a.go")));
    assert!(settled.files.contains(&dir.path().join("a/embed.txt")));
    assert!(settled.files.contains(&PathBuf::from("/outside/go.mod")));
    assert!(settled.files.contains(&PathBuf::from("/outside/b/b.go")));
    assert!(settled.folders.contains(&dir.path().to_path_buf()));
    assert!(settled.folders.contains(&PathBuf::from("/outside")));
    assert!(settled.outputs.contains(&PathBuf::from("/tmp/gocache")));
    assert!(settled.outputs.contains(&dir.path().join("tmp-go")));
    assert!(settled_answer(&list, "", &[], &no_ask).is_none());
}

#[test]
fn settled_answer_watches_what_embeds_and_explicit_patterns_reach() {
    let dir = tempfile::tempdir().expect("hidden dir test");
    let gomod = dir.path().join("go.mod");
    std::fs::write(&gomod, "module x\n\ngo 1.24\n").expect("go.mod");
    let gomod_str = gomod.to_str().expect("utf8");
    let list = ToolQuery::new("go", ["list", "-deps", "-test", "./..."], dir.path());
    let env_query = ToolQuery::new("go", SETTINGS, dir.path());
    let env_json = serde_json::to_string(&BTreeMap::from([("GOMOD", gomod_str)])).expect("json");
    let no_ask = |_: &ToolQuery| -> Result<String, String> { Err("unexpected ask".into()) };
    let plain = format!(
        r#"{{"ImportPath":"x/a","Name":"a","Dir":"{w}/a","Module":{{"Main":true,"Dir":"{w}","GoMod":"{m}"}},"GoFiles":["a.go"]}}"#,
        w = dir.path().display(),
        m = gomod_str,
    );
    let settled =
        settled_answer(&list, &plain, &[(&env_query, env_json.as_str())], &no_ask).expect("plain");
    assert!(settled.whole.is_empty());
    assert!((settled.skip_ignored)("testdata", true));
    assert!((settled.skip_ignored)(".env", false));
    assert!(!(settled.skip_ignored)("sub/go.mod", false));
    assert!(!(settled.omitted_affects)("README.md"));
    assert!((settled.omitted_affects)("lib/tagged.go"));

    let embedded = format!(
        r#"{{"ImportPath":"x/a","Name":"a","Dir":"{w}/a","Module":{{"Main":true,"Dir":"{w}","GoMod":"{m}"}},"GoFiles":["a.go"],"EmbedPatterns":["all:testdata"]}}"#,
        w = dir.path().display(),
        m = gomod_str,
    );
    let settled_embed = settled_answer(
        &list,
        &embedded,
        &[(&env_query, env_json.as_str())],
        &no_ask,
    )
    .expect("embed");
    let testdata = dir.path().join("a/testdata");
    assert_eq!(
        settled_embed.whole,
        [testdata],
        "every file there can be embedded"
    );
    assert!(!(settled_embed.omitted_affects)("README.md"));

    let explicit_list = ToolQuery::new(
        "go",
        ["list", "-deps", "-test", "./testdata/..."],
        dir.path(),
    );
    let settled_explicit = settled_answer(
        &explicit_list,
        &plain,
        &[(&env_query, env_json.as_str())],
        &no_ask,
    )
    .expect("explicit");
    assert!(!(settled_explicit.skip_ignored)("testdata", true));
}

#[test]
fn settled_answer_watches_what_the_embeds_of_tests_reach() {
    let dir = tempfile::tempdir().expect("test embeds dir");
    let gomod = dir.path().join("go.mod");
    std::fs::write(&gomod, "module x\n\ngo 1.24\n").expect("go.mod");
    let gomod_str = gomod.to_str().expect("utf8");
    let list = ToolQuery::new("go", ["list", "-deps", "-test", "./..."], dir.path());
    let env_query = ToolQuery::new("go", SETTINGS, dir.path());
    let env_json = serde_json::to_string(&BTreeMap::from([("GOMOD", gomod_str)])).expect("json");
    let no_ask = |_: &ToolQuery| -> Result<String, String> { Err("unexpected ask".into()) };
    for case in [
        format!(
            r#"{{"ImportPath":"x/a","Name":"a","Dir":"{w}/a","Module":{{"Main":true,"Dir":"{w}","GoMod":"{m}"}},"GoFiles":["a.go"],"TestEmbedPatterns":["testdata"]}}"#,
            w = dir.path().display(),
            m = gomod_str,
        ),
        format!(
            r#"{{"ImportPath":"x/a","Name":"a","Dir":"{w}/a","Module":{{"Main":true,"Dir":"{w}","GoMod":"{m}"}},"GoFiles":["a.go"],"XTestEmbedPatterns":["testdata"]}}"#,
            w = dir.path().display(),
            m = gomod_str,
        ),
        format!(
            r#"{{"ImportPath":"x/a [x/a.test]","Name":"a","Dir":"{w}/a","Module":{{"Main":true,"Dir":"{w}","GoMod":"{m}"}},"GoFiles":["a.go"],"EmbedFiles":["testdata/base.txt"]}}"#,
            w = dir.path().display(),
            m = gomod_str,
        ),
    ] {
        let settled = settled_answer(&list, &case, &[(&env_query, env_json.as_str())], &no_ask)
            .expect("settled");
        let testdata = dir.path().join("a/testdata");
        let embedded = settled
            .whole
            .iter()
            .any(|place| testdata.starts_with(place));
        assert!(embedded, "a test's embed must watch testdata: {case}");
    }
}

#[test]
fn inputs_fails_when_go_mod_edit_json_fails() {
    let dir = tempfile::tempdir().expect("dir");
    let root = dir.path();
    fastgate_workspace::config::migrate::write_test_project(
        root.join("fastgate.toml"),
        crate::tests::GO_PROJECT,
    )
    .expect("config");
    let gomod = root.join("go.mod");
    std::fs::write(
        &gomod,
        "module example.test/app\n\ngo 1.16\n\nreplace example.test/tools => ../tools\n",
    )
    .expect("go.mod");
    let loaded =
        fastgate_workspace::config::load(&fastgate_workspace::config::LoadOptions::files_only(
            fastgate_workspace::config::Find::Upward(root.to_path_buf()),
        ))
        .expect("load");
    let gomod_str = gomod.to_str().expect("utf8").to_owned();
    let root_str = root.to_str().expect("utf8").to_owned();
    let ask = |q: &ToolQuery| -> Result<String, String> {
        match q.args.first().map(String::as_str) {
            Some("version") => Ok("go version go1.27.4 linux/amd64\n".into()),
            Some("env") => Ok(serde_json::to_string(&BTreeMap::from([
                ("GOMOD", gomod_str.as_str()),
                ("GOWORK", "off"),
                ("GOFLAGS", ""),
                ("CGO_ENABLED", "0"),
            ]))
            .expect("env json")),
            Some("list") => Ok(format!(
                r#"{{"ImportPath":"example.test/app","Name":"app","Dir":"{root_str}","Module":{{"Main":true,"Dir":"{root_str}","GoMod":"{gomod_str}"}},"GoFiles":["a.go"]}}"#
            )),
            Some("mod") => Err("go mod edit failed".into()),
            other => Err(format!("unexpected query: {other:?}")),
        }
    };
    let err = inputs(&loaded.root, go_run(&loaded), &ask).expect_err(
        "failed go mod edit -json must return Err from pass::inputs instead of silently dropping local replace manifests",
    );
    assert!(err.contains("go mod edit failed"), "{err}");
}

#[test]
fn the_code_beside_go_that_each_package_builds_is_named() {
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
    let listed = listed::read(printed).expect("read");
    let native: Vec<_> = listed
        .own
        .iter()
        .map(|own| (own.path.as_str(), own.native))
        .collect();
    let cgo = Some("builds C code with cgo");
    assert_eq!(
        native,
        [
            ("x/c", cgo),
            ("x/c", cgo),
            ("x/s", Some("builds assembly")),
            ("x/plain", None)
        ]
    );
    assert_eq!(
        listed.foreign.as_deref(),
        Some("`lib` builds C code with cgo")
    );
}

#[test]
fn each_module_s_go_mod_and_the_vendored_code_count() {
    let printed = r#"
{"ImportPath":"x/a","Name":"a","Dir":"/w/a","Module":{"Main":true,"Dir":"/w","GoMod":"/w/go.mod"},
 "GoFiles":["a.go"]}
{"ImportPath":"lib","Name":"lib","Dir":"/w/vendor/lib","Module":{"Path":"lib","Version":"v1.0.0"},
 "GoFiles":["lib.go"],"EmbedFiles":["data.txt"]}
"#;
    let mut found = PassInputs::default();
    let vendor = Some(PathBuf::from("/w/vendor/modules.txt"));
    let beside = paths(&["/w/go.work"]);
    let listed = listed::read(printed).expect("listed");
    own(&listed, (vendor, beside), &mut BTreeMap::new(), &mut found).expect("read");
    assert_eq!(found.folders, paths(&["/w"]));
    let files = [
        "/w/a/a.go",
        "/w/go.mod",
        "/w/go.work",
        "/w/vendor/lib/data.txt",
        "/w/vendor/lib/lib.go",
        "/w/vendor/modules.txt",
    ];
    assert_eq!(found.files, paths(&files));
}

#[test]
fn a_program_around_go_s_tools_or_tests_can_read_files_that_no_tool_names() {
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
fn a_flag_that_may_name_a_file_or_is_no_flag_gives_a_reason() {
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
    assert_eq!(profile("-pgo=off"), None);
    assert_eq!(profile("-pgo=auto"), None);
    assert_eq!(
        profile("-pgo=cpu.pprof"),
        Some(folder.path().join("cpu.pprof"))
    );
    assert_eq!(profile("-pgo=gone.pprof"), None);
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
fn c_code_whose_headers_go_does_not_see_keeps_no_pass() {
    let own = r#"{"ImportPath":"x/c","Name":"c","Dir":"/w/c","Module":{"Main":true,"Dir":"/w"},"GoFiles":["c.go"],"SFiles":["c.s"]}"#;
    let released = r#"{"ImportPath":"dep","Name":"dep","Dir":"/mod/dep@v1","Module":{"Dir":"/mod/dep@v1","Version":"v1.0.0"},"CgoFiles":["dep.go"]}"#;
    let standard = r#"{"ImportPath":"runtime/cgo","Name":"cgo","Dir":"/go/src/runtime/cgo","Standard":true,"CgoFiles":["cgo.go"]}"#;
    let defaults = [
        ("CGO_CFLAGS", "-O2 -g"),
        ("CGO_CPPFLAGS", ""),
        ("CGO_CXXFLAGS", "-O2 -g"),
        ("CGO_FFLAGS", "-O2 -g"),
        ("CGO_LDFLAGS", "-O2 -g"),
    ];
    let why = |printed: &str, own: &[(&str, &str)], compiler: Option<&str>| {
        let mut all = defaults.to_vec();
        all.extend(own.iter().copied());
        let read = settings(&all).expect("read");
        let env = BTreeMap::from([("CPATH".to_owned(), String::new())]);
        let listed = listed::read(printed).expect("listed");
        native(&listed, &read, &env, compiler.map(str::to_owned))
    };
    let says = |why: Option<String>, said: &str| why.is_some_and(|why| why.contains(said));
    assert!(says(why(own, &[], None), "`x/c` builds assembly"));
    assert!(says(
        why(released, &[], None),
        "`dep` builds C code with cgo"
    ));
    assert_eq!(why(standard, &[], None), None);
    let flags = why(standard, &[("CGO_CFLAGS", "-I/w/include")], None);
    assert!(says(flags, "CGO_CFLAGS"));
    let odd = why(standard, &[], Some("`CC` holds arguments"));
    assert!(says(odd, "`CC` holds arguments"));
}

#[cfg(unix)]
#[test]
fn every_file_the_path_may_find_for_a_c_compiler_counts_with_whether_it_is_a_program() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().expect("folder");
    let (first, second) = (folder.path().join("first"), folder.path().join("my tools"));
    for (dir, mode) in [(&first, 0o644), (&second, 0o755)] {
        std::fs::create_dir_all(dir).expect("tools");
        std::fs::write(dir.join("mycc"), "#!/bin/sh\n").expect("script");
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(dir.join("mycc"), mode).expect("mode");
    }
    let search = std::env::join_paths([&first, &second]).expect("path");
    let read = settings(&[
        ("CGO_ENABLED", "1"),
        ("CC", "mycc"),
        ("CXX", "'my tools/mycc' -x"),
    ])
    .expect("read");
    let asked = |_: &str, _: &[&str]| Ok(String::new());
    let real = |path: PathBuf| fastgate_base::path::canonical(path).expect("real");
    let outside = Path::new("/nowhere");
    let mut facts = Vec::new();
    let found = compilers(&read, (outside, folder.path(), &search), &asked, &mut facts);
    let (cc, cxx) = (real(first.join("mycc")), real(second.join("mycc")));
    assert_eq!(found.files, [cc.clone(), cxx.clone(), cxx.clone()]);
    let listed = |name: &str| {
        facts
            .iter()
            .find(|fact| fact.name() == name)
            .map(|fact| fact.value().to_owned())
    };
    let lines = format!(
        "{}: file\n{}: program",
        first.join("mycc").display(),
        second.join("mycc").display()
    );
    assert_eq!(listed("CC found"), Some(lines));
    assert_eq!(found.odd.as_deref(), Some("`CXX` holds arguments"));
    let inside = real(folder.path().to_owned());
    let found = compilers(&read, (&inside, folder.path(), &search), &asked, &mut facts);
    assert_eq!(
        found.odd.as_deref(),
        Some("`CC` is a program of the checkout")
    );
}

#[test]
fn a_released_assembly_package_needs_a_sum_and_only_covered_includes() {
    let root = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(root.path()).unwrap();
    let cache = root.join("mod");
    let dir = cache.join("example.test/dep@v1.0.0");
    let manifest = root.join("go.mod");
    std::fs::create_dir_all(&dir).unwrap();
    let hash = "h1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    let sum = format!("example.test/dep v1.0.0 {hash}\n");
    std::fs::write(root.join("go.sum"), &sum).unwrap();
    let settings = settings(&[
        ("GOMODCACHE", cache.to_str().unwrap()),
        ("GOMOD", manifest.to_str().unwrap()),
    ])
    .unwrap();
    let package = serde_json::json!({
        "ImportPath":"example.test/dep", "Name":"dep", "Dir":dir,
        "Module":{"Path":"example.test/dep","Dir":dir,"Version":"v1.0.0","Sum":hash},
        "SFiles":["asm.s"],
    });
    let why = |pkg: &serde_json::Value, source: &str| {
        std::fs::write(dir.join("asm.s"), source).unwrap();
        let listed = listed::read(&pkg.to_string()).unwrap();
        native(&listed, &settings, &BTreeMap::new(), None)
    };
    let safe = "#include \"textflag.h\"\nTEXT ·value(SB), NOSPLIT, $0-8\n";
    assert_eq!(why(&package, safe), None);
    for bad in [
        "/* // */ #include \"../../external.h\"",
        "#include \"../../external.h\"",
        "#include \"/other.h\"",
        "#define P \"/other.h\"\n#include P",
        "#include \"..\\x2fother.h\"",
    ] {
        assert!(why(&package, bad).is_some(), "{bad}");
    }
    let mut changed = package.clone();
    changed["Module"]["Replace"] = serde_json::json!({"Dir":root});
    assert!(why(&changed, safe).is_some());
    changed = package.clone();
    changed["Module"]["Sum"] = serde_json::json!("");
    assert!(why(&changed, safe).is_some());
    std::fs::write(dir.join("textflag.h"), "#include \"/other.h\"").unwrap();
    assert!(why(&package, safe).is_some());
    std::fs::remove_file(dir.join("textflag.h")).unwrap();
    std::fs::write(root.join("go.sum"), "").unwrap();
    assert!(why(&package, safe).is_some());
}

/// Go says where it builds before it builds: in the person's own cache inside the checkout, or in
/// the folders that fastgate gives it in its home. Neither folder exists yet.
#[test]
fn the_folders_go_builds_in_are_named_before_the_first_build() {
    use fastgate_workspace::config::{Find, LoadOptions, load};
    let dir = tempfile::tempdir().expect("project");
    let path = dir.path().join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(&path, crate::tests::GO_PROJECT)
        .expect("config");
    let loaded = load(&LoadOptions::files_only(Find::File(path))).expect("loads");
    let root = loaded.root.clone();
    let module = format!(
        r#"{{"ImportPath":"x/a","Name":"a","Dir":"{0}/a","Module":{{"Main":true,"Dir":"{0}"}},"GoFiles":["a.go"]}}"#,
        root.display()
    );
    let home = tempfile::tempdir().expect("a home");
    let home = home.path().join("go");
    for (cache, temp) in [
        (root.join(".gocache"), String::new()),
        (home.join("cache"), home.join("tmp").display().to_string()),
    ] {
        let printed = serde_json::json!({
            "GOOS": "linux", "CGO_ENABLED": "0", "GOCACHE": cache, "GOTMPDIR": temp,
        });
        let ask = |query: &ToolQuery| {
            Ok(match query.args[0].as_str() {
                "version" => "go version go1.27.4 linux/amd64".to_owned(),
                "env" => printed.to_string(),
                _ => module.clone(),
            })
        };
        let found = inputs(&root, go_run(&loaded), &ask).expect("inputs");
        let mut named = vec![cache.clone()];
        named.extend((!temp.is_empty()).then(|| PathBuf::from(&temp)));
        assert_eq!(found.build_outputs, named);
        assert!(named.iter().all(|folder| !folder.exists()));
    }
}
