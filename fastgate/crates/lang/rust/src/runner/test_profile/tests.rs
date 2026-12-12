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
