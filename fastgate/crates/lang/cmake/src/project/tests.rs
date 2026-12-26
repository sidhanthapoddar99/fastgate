use super::*;

fn project(words: &[String]) -> Project<'_> {
    Project {
        source: ".",
        preset: None,
        share: true,
        build_type: None,
        words,
        promise: None,
        configure_reads: &[],
        data_readers: None,
    }
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// A folder with the programs `names`, and an environment that finds them.
fn programs(names: &[&str]) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().expect("a folder");
    for name in names {
        let path = dir.path().join(name);
        std::fs::write(&path, "").expect("a program");
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .expect("an executable");
    }
    let search = dir.path().display().to_string();
    (dir, search)
}

#[test]
fn a_cache_entry_is_read_as_cmake_reads_it() {
    let words = words(&["-DA=1", "-D", "B:STRING=x=y", "-DA:BOOL=2", "-DCC=3"]);
    let project = project(&words);
    assert_eq!(project.entry("A"), Some("2"));
    assert_eq!(project.entry("B"), Some("x=y"));
    assert_eq!(project.entry("C"), None);
}

#[test]
fn ninja_is_taken_when_it_is_installed_and_nothing_else_is_named() {
    let (_dir, search) = programs(&["ninja"]);
    let with = |name: &str| (name == "PATH").then(|| search.clone());
    assert_eq!(project(&[]).generator(Path::new("/"), &with), Some("Ninja"));
    assert_eq!(project(&[]).generator(Path::new("/"), &|_| None), None);
    for named in [&["-G", "Unix Makefiles"][..], &["-GUnix Makefiles"]] {
        assert_eq!(
            project(&words(named)).generator(Path::new("/"), &with),
            None
        );
    }
    let named = |name: &str| with(name).or((name == "CMAKE_GENERATOR").then(|| "Xcode".into()));
    assert_eq!(project(&[]).generator(Path::new("/"), &named), None);
    let preset = Project {
        preset: Some("ci"),
        ..project(&[])
    };
    assert_eq!(preset.generator(Path::new("/"), &with), None);
}

#[test]
fn the_compiler_is_the_one_cmake_would_take() {
    let (dir, search) = programs(&["gcc", "clang", "mine"]);
    let at = |name: &str| Some(dir.path().join(name));
    let env = |cc: Option<&'static str>| {
        let search = search.clone();
        move |name: &str| match name {
            "PATH" => Some(search.clone()),
            "CC" => cc.map(str::to_owned),
            _ => None,
        }
    };
    let c = COMPILERS[0];
    assert_eq!(
        compiler(&project(&[]), c, Path::new("/"), &env(None)),
        at("gcc")
    );
    assert_eq!(
        compiler(&project(&[]), c, Path::new("/"), &env(Some("clang"))),
        at("clang")
    );
    let with_words = env(Some("clang --target=x"));
    assert_eq!(
        compiler(&project(&[]), c, Path::new("/"), &with_words),
        at("clang")
    );
    // CMake reads its own entry before the variable.
    let entry = words(&["-DCMAKE_C_COMPILER=mine"]);
    let named = compiler(&project(&entry), c, Path::new("/"), &env(Some("clang")));
    assert_eq!(named, at("mine"));
    assert_eq!(
        compiler(&project(&[]), c, Path::new("/"), &env(Some("absent"))),
        None
    );
}

#[test]
fn every_settings_file_is_found_or_named() {
    let dir = tempfile::tempdir().expect("a folder");
    let put = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
        std::fs::write(&path, text).expect("a file");
        path
    };
    let tools = put("cmake/tools.cmake", "");
    let first = put("first.cmake", "");
    let top = put("CMakePresets.json", r#"{"include": ["cmake/more.json"]}"#);
    let more = put("cmake/more.json", "{}");
    let all = words(&[
        "-DCMAKE_TOOLCHAIN_FILE=cmake/tools.cmake",
        "-C",
        "first.cmake",
    ]);
    let project = Project {
        preset: Some("ci"),
        ..project(&all)
    };
    let files = project.settings_files(dir.path(), &|_| None);
    assert_eq!(files, Ok(vec![tools, first, top, more]));
    let gone = words(&["--toolchain", "gone.cmake"]);
    let gone = Project {
        words: &gone,
        promise: None,
        ..project
    };
    let why = gone
        .settings_files(dir.path(), &|_| None)
        .expect_err("gone");
    assert!(why.contains("gone.cmake"), "{why}");
    put(
        "CMakePresets.json",
        r#"{"include": ["$penv{HOME}/x.json"]}"#,
    );
    assert!(project.settings_files(dir.path(), &|_| None).is_err());
}

#[test]
fn only_what_cmake_reads_of_the_environment_counts() {
    let all = [
        "CC",
        "CMAKE_PREFIX_PATH",
        "Boost_ROOT",
        "HOME",
        "CMAKE_BUILD_PARALLEL_LEVEL",
        "FASTGATE_ROOT",
    ];
    let env = all.map(|name| (name.to_owned(), String::new()));
    let read: Vec<String> = read_env(env.into_iter()).map(|(name, _)| name).collect();
    assert_eq!(read, ["CC", "CMAKE_PREFIX_PATH", "Boost_ROOT"]);
}
