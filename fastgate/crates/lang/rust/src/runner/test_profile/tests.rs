use super::*;
use fastgate_workspace::config::OptLevel;

fn environment(folder: &Path) -> Environment {
    Environment::from([("CARGO_HOME".into(), folder.as_os_str().into())])
}

fn settings() -> TestProfile {
    TestProfile {
        opt_level: Some(OptLevel::Level(0)),
        ..TestProfile::default()
    }
}

#[test]
fn sources_follow_cargo_inheritance_and_preserve_exact_selectors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let home = root.join("cargo-home");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(root.join(".cargo")).unwrap();
    for (path, body) in [
        ("Cargo.toml", "[profile.dev.package.old]\ndebug = true"),
        (
            "cargo-home/config",
            "[profile.release.package.'parent@1.0.0']\ndebug = 2",
        ),
        (
            ".cargo/config.toml",
            "include = ['profiles.toml']\n[profile.test]\ninherits = 'release'",
        ),
        (
            ".cargo/profiles.toml",
            "[profile.test.package.'child:2.0.0']\ndebug = true",
        ),
    ] {
        std::fs::write(root.join(path), body).unwrap();
    }
    let text = config(root, root, &environment(&home), settings()).unwrap();
    let doc: Value = toml::from_str(&text).unwrap();
    let profile = doc["profile"]["test"].as_table().unwrap();
    let packages = profile["package"].as_table().unwrap();
    assert_eq!(
        packages.keys().map(String::as_str).collect::<Vec<_>>(),
        ["child:2.0.0", "parent@1.0.0"]
    );
    assert_eq!(profile.len(), 2);
    assert_eq!(profile["opt-level"].as_integer(), Some(0));
    for fields in packages.values() {
        let fields = fields.as_table().unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields["opt-level"].as_integer(), Some(0));
    }
}

#[test]
fn unreadable_sources_and_ambiguous_environment_overrides_stop_generation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut env = environment(root);
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    std::fs::write(root.join("config.toml"), "[bad").unwrap();
    let error = config(root, root, &env, settings()).unwrap_err();
    assert!(error.contains("config.toml"), "{error}");
    std::fs::write(root.join("config.toml"), "").unwrap();
    let name = "CARGO_PROFILE_DEV_PACKAGE_UNCLEAR_OPT_LEVEL";
    env.insert(name.into(), "3".into());
    let error = config(root, root, &env, settings()).unwrap_err();
    assert!(error.contains(name), "{error}");
}

#[test]
fn concurrent_profile_preparations_publish_one_complete_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(
        root.join("Cargo.toml"),
        "[profile.dev.package.'*']\nopt-level = 2",
    )
    .unwrap();
    let env = environment(root);
    let folder = Folder::claim(&root.join("coordinator=1")).unwrap();
    let gate = std::sync::Barrier::new(8);
    let paths = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    gate.wait();
                    prepare_config(&folder, root, root, &env, settings()).unwrap()
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(paths.iter().all(|path| path == &paths[0]), "{paths:?}");
    let path = Path::new(&paths[0]);
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        config(root, root, &env, settings()).unwrap()
    );
    let file = std::fs::File::open(path).unwrap();
    let identity = fastgate_base::fs::file::id_from_file(&file).unwrap();
    assert_eq!(
        prepare_config(&folder, root, root, &env, settings()).unwrap(),
        paths[0]
    );
    assert_eq!(fastgate_base::fs::file::id_at(path).unwrap(), identity);
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
}

#[test]
fn a_conflicting_profile_file_stands_and_preparation_refuses_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    let env = environment(root);
    let folder = Folder::claim(&root.join("coordinator")).unwrap();
    let path = prepare_config(&folder, root, root, &env, settings()).unwrap();
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("= 0", "= 1");
    std::fs::write(&path, &text).unwrap();
    let error = prepare_config(&folder, root, root, &env, settings()).unwrap_err();
    assert!(error.contains("different contents"), "{error}");
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
}

#[test]
fn empty_inherits_names_its_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let manifest = root.join("Cargo.toml");
    std::fs::write(&manifest, "[profile.test]\ninherits = ''").unwrap();
    let mut env = environment(root);
    let error = config(root, root, &env, settings()).unwrap_err();
    assert!(
        error.contains("profile.test.inherits") && error.contains("Cargo.toml"),
        "{error}"
    );
    std::fs::write(&manifest, "").unwrap();
    env.insert("CARGO_PROFILE_TEST_INHERITS".into(), "".into());
    let error = config(root, root, &env, settings()).unwrap_err();
    assert!(
        error.contains("CARGO_PROFILE_TEST_INHERITS") && error.contains("nonempty"),
        "{error}"
    );
}
