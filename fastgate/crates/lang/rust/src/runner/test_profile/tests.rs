use super::plan::{CrateGraph, CrateInfo, selector_matches, validate_strict_packages};
use super::*;
use fastgate_workspace::config::{
    DebugInfo, OptLevel, PackageProfile, ProfileValue, Source, SplitDebuginfo,
};

fn environment(folder: &Path) -> Environment {
    Environment::from([("CARGO_HOME".into(), folder.as_os_str().into())])
}

fn debug_settings() -> TestProfile {
    TestProfile {
        debug: Some(DebugInfo::Level(0)),
        ..TestProfile::default()
    }
}

/// A workspace crate at 0.1.0.
fn own(name: &str) -> CrateInfo {
    CrateInfo {
        name: name.into(),
        version: "0.1.0".into(),
        is_own: true,
        is_proc_macro: false,
        is_target_dep: false,
    }
}

/// A dependency the test build links.
fn dep(name: &str, version: &str) -> CrateInfo {
    CrateInfo {
        version: version.into(),
        is_own: false,
        is_target_dep: true,
        ..own(name)
    }
}

/// A dependency only a build script uses.
fn build_dep(name: &str, version: &str) -> CrateInfo {
    CrateInfo {
        is_target_dep: false,
        ..dep(name, version)
    }
}

fn graph(crates: impl Into<Vec<CrateInfo>>) -> CrateGraph {
    CrateGraph {
        crates: crates.into(),
        has_full_graph: true,
    }
}

fn own_graph() -> CrateGraph {
    graph([
        own("a"),
        own("b"),
        dep("dep", "1.0.0"),
        build_dep("bdep", "0.5.0"),
    ])
}

/// The text fastgate writes for the project at `root`, with the debug level it sets by default.
fn written(
    root: &Path,
    env: &Environment,
    settings: &TestProfile,
    graph: &CrateGraph,
) -> Result<Option<String>, String> {
    config(root, root, env, (settings, false), graph, TEST)
}

/// The `[profile.test]` table fastgate writes for a project with this `Cargo.toml`, empty when it
/// writes none.
fn planned(manifest: &str, settings: &TestProfile, graph: &CrateGraph) -> Result<Table, String> {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let Some(text) = written(root, &environment(root), settings, graph)? else {
        return Ok(Table::new());
    };
    let doc: Value = toml::from_str(&text).unwrap();
    let test = doc["profile"]["test"].as_table().unwrap();
    assert!(!test.is_empty(), "{text}");
    Ok(test.clone())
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
    let text = written(root, &environment(&home), &debug_settings(), &own_graph())
        .unwrap()
        .expect("generates config");
    let doc: Value = toml::from_str(&text).unwrap();
    let profile = doc["profile"]["test"].as_table().unwrap();
    let packages = profile["package"].as_table().unwrap();
    assert_eq!(
        packages.keys().map(String::as_str).collect::<Vec<_>>(),
        ["child:2.0.0", "parent@1.0.0"]
    );
    assert_eq!(profile.len(), 2);
    assert_eq!(profile["debug"].as_integer(), Some(0));
    for fields in packages.values() {
        let fields = fields.as_table().unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields["debug"].as_integer(), Some(0));
    }
}

#[test]
fn opt_level_targets_unnamed_own_crates_and_keeps_project_named_crates() {
    let settings = TestProfile {
        opt_level: Some(OptLevel::Level(0)),
        ..TestProfile::default()
    };
    let manifest = "[profile.dev.package.'*']\nopt-level = 1\n[profile.dev.package.'b:0.1.0']\nopt-level = 1\n";
    let profile = planned(manifest, &settings, &own_graph()).unwrap();
    assert!(
        !profile.contains_key("opt-level"),
        "base opt-level must not go to [profile.test]"
    );
    let packages = profile["package"].as_table().unwrap();
    assert_eq!(packages["a"]["opt-level"].as_integer(), Some(0));
    assert!(!packages.contains_key("b:0.1.0"));
    assert!(!packages.contains_key("b"));
    assert!(!packages.contains_key("dep"));
    assert!(!packages.contains_key("*"));
}

#[test]
fn package_override_reuses_longer_project_selector_and_deps_skip_build_only() {
    let mut settings = TestProfile {
        dependencies: PackageProfile {
            opt_level: Some(ProfileValue::Value(OptLevel::Level(2))),
            split_debuginfo: Some(ProfileValue::Value(SplitDebuginfo::Off)),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    settings.package.insert(
        "b".into(),
        PackageProfile {
            opt_level: Some(ProfileValue::Value(OptLevel::Level(0))),
            ..PackageProfile::default()
        },
    );
    let manifest = "[profile.dev.package.'b:0.1.0']\nopt-level = 1\n";
    let profile = planned(manifest, &settings, &own_graph()).unwrap();
    let packages = profile["package"].as_table().unwrap();
    assert_eq!(packages["b:0.1.0"]["opt-level"].as_integer(), Some(0));
    assert!(!packages.contains_key("b"));
    assert_eq!(packages["dep"]["opt-level"].as_integer(), Some(2));
    assert_eq!(packages["dep"]["split-debuginfo"].as_str(), Some("off"));
    assert!(!packages.contains_key("bdep"));
}

#[test]
fn debug_project_escape_on_dependencies_keeps_root_unset() {
    let settings = TestProfile {
        debug: Some(DebugInfo::Level(0)),
        dependencies: PackageProfile {
            debug: Some(ProfileValue::Project),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    let profile = planned("", &settings, &own_graph()).unwrap();
    assert!(!profile.contains_key("debug"));
    let packages = profile["package"].as_table().unwrap();
    assert_eq!(packages["a"]["debug"].as_integer(), Some(0));
    assert_eq!(packages["b"]["debug"].as_integer(), Some(0));
    assert!(!packages.contains_key("dep"));
    assert!(!packages.contains_key("bdep"));
}

#[test]
fn selector_matches_handles_versions_prefixes_and_wildcards() {
    assert!(!selector_matches("*", "a", "0.1.0"));
    assert!(selector_matches("a", "a", "0.1.0"));
    assert!(selector_matches("b:0.1.0", "b", "0.1.0"));
    assert!(selector_matches("b@0.1", "b", "0.1.0"));
    assert!(!selector_matches("b@0.1", "b", "0.10.0"));
    assert!(selector_matches(
        "registry+https://example.com#serde@1.0.228",
        "serde",
        "1.0.228"
    ));
}

#[test]
fn strict_package_validation_reports_fg2039_with_suggestion() {
    let strict = BTreeMap::from([(
        "depp".to_owned(),
        Source::File {
            file: ".fastgate/languages/rust.yaml".into(),
            line: 5,
            column: 1,
        },
    )]);
    let known: Vec<(String, String)> = own_graph()
        .crates
        .into_iter()
        .map(|c| (c.name, c.version))
        .collect();
    let err = validate_strict_packages(&strict, &known, &[]).unwrap_err();
    assert_eq!(
        err.code.id,
        fastgate_diag::codes::config::UNKNOWN_PROFILE_CRATE.id
    );
    assert!(err.cause.contains("did you mean `dep`"), "{}", err.cause);
}

#[test]
fn unreadable_sources_and_active_conflicting_package_env_stop_generation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut env = environment(root);
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    std::fs::write(root.join("config.toml"), "[bad").unwrap();
    let error = written(root, &env, &debug_settings(), &own_graph()).unwrap_err();
    assert!(error.contains("config.toml"), "{error}");

    // Cargo ignores uppercase `CARGO_PROFILE_DEV_PACKAGE_DEP_OPT_LEVEL`, so fastgate does too.
    std::fs::write(root.join("config.toml"), "").unwrap();
    env.insert("CARGO_PROFILE_DEV_PACKAGE_DEP_OPT_LEVEL".into(), "3".into());
    assert!(written(root, &env, &debug_settings(), &own_graph()).is_ok());

    // Cargo honors exact-case `CARGO_PROFILE_DEV_PACKAGE_<sel>_<FIELD>` only when config.toml
    // defines `[profile.dev.package.<sel>]`: allowed when no explicit key touches that crate+field,
    // refused when fastgate explicitly sets that same crate and field.
    std::fs::write(root.join("config.toml"), "[profile.dev.package.a]\n").unwrap();
    let active = "CARGO_PROFILE_DEV_PACKAGE_a_OPT_LEVEL";
    env.insert(active.into(), "3".into());
    assert!(written(root, &env, &debug_settings(), &own_graph()).is_ok());
    let mut opt_settings = debug_settings();
    opt_settings.opt_level = Some(OptLevel::Level(1));
    let error = written(root, &env, &opt_settings, &own_graph()).unwrap_err();
    assert!(error.contains(active), "{error}");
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
    let settings = debug_settings();
    let graph = own_graph();
    let gate = std::sync::Barrier::new(8);
    let paths = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    gate.wait();
                    prepare_config(&folder, root, root, &env, &settings, false, &graph)
                        .unwrap()
                        .expect("generates config")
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
        written(root, &env, &settings, &graph)
            .unwrap()
            .expect("generates config")
    );
    let file = std::fs::File::open(path).unwrap();
    let identity = fastgate_base::fs::file::id_from_file(&file).unwrap();
    assert_eq!(
        prepare_config(&folder, root, root, &env, &settings, false, &graph)
            .unwrap()
            .expect("generates config"),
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
    let settings = debug_settings();
    let graph = own_graph();
    let path = prepare_config(&folder, root, root, &env, &settings, false, &graph)
        .unwrap()
        .expect("generates config");
    let text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("= 0", "= 1");
    std::fs::write(&path, &text).unwrap();
    let error = prepare_config(&folder, root, root, &env, &settings, false, &graph).unwrap_err();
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
    let error = written(root, &env, &debug_settings(), &own_graph()).unwrap_err();
    assert!(
        error.contains("profile.test.inherits") && error.contains("Cargo.toml"),
        "{error}"
    );
    std::fs::write(&manifest, "").unwrap();
    env.insert("CARGO_PROFILE_TEST_INHERITS".into(), "".into());
    let error = written(root, &env, &debug_settings(), &own_graph()).unwrap_err();
    assert!(
        error.contains("CARGO_PROFILE_TEST_INHERITS") && error.contains("nonempty"),
        "{error}"
    );
}

#[test]
fn proc_macro_workspace_member_is_left_out_of_wide_opt_and_escaped_debug() {
    let mut graph = own_graph();
    graph.crates.push(CrateInfo {
        is_proc_macro: true,
        ..own("own-m")
    });
    let settings = TestProfile {
        opt_level: Some(OptLevel::Level(0)),
        debug: Some(DebugInfo::Level(0)),
        dependencies: PackageProfile {
            debug: Some(ProfileValue::Project),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    let profile = planned("", &settings, &graph).unwrap();
    let packages = profile["package"].as_table().unwrap();
    assert!(packages.contains_key("a"), "{profile}");
    assert!(
        !packages.contains_key("own-m"),
        "proc-macro member must stay on build-override: {profile}"
    );
}

#[test]
fn versioned_and_bare_package_tables_join_field_by_field_and_refuse_conflicting_bare_project_table()
{
    let dup_graph = graph([dep("dup", "0.1.0"), dep("dup", "0.2.0")]);

    // Field-by-field join + keeping `"project"` over bare package.
    let mut settings = TestProfile::default();
    settings.package.insert(
        "dup".into(),
        PackageProfile {
            opt_level: Some(ProfileValue::Value(OptLevel::Level(3))),
            debug: Some(ProfileValue::Value(DebugInfo::Level(0))),
            ..PackageProfile::default()
        },
    );
    settings.package.insert(
        "dup@0.1.0".into(),
        PackageProfile {
            opt_level: Some(ProfileValue::Project),
            ..PackageProfile::default()
        },
    );
    let profile = planned("", &settings, &dup_graph).unwrap();
    let packages = profile["package"].as_table().unwrap();
    assert_eq!(packages["dup@0.1.0"]["debug"].as_integer(), Some(0));
    assert!(
        packages["dup@0.1.0"].get("opt-level").is_none(),
        "{profile}"
    );
    assert_eq!(packages["dup@0.2.0"]["debug"].as_integer(), Some(0));
    assert_eq!(packages["dup@0.2.0"]["opt-level"].as_integer(), Some(3));

    // Bare project selector covering versions that need different values -> error.
    let mut conflict = TestProfile::default();
    conflict.package.insert(
        "dup@0.1.0".into(),
        PackageProfile {
            opt_level: Some(ProfileValue::Value(OptLevel::Level(3))),
            ..PackageProfile::default()
        },
    );
    let err = planned(
        "[profile.dev.package.dup]\nopt-level = 1\n",
        &conflict,
        &dup_graph,
    )
    .unwrap_err();
    assert!(
        err.contains("dup") && err.contains("opt-level") && err.contains("dup@0.1.0"),
        "{err}"
    );
}

#[test]
fn url_selectors_take_name_from_last_segment_and_refuse_unclear_tables() {
    assert!(selector_matches(
        "path+file:///tmp/own-a#0.1.0",
        "own-a",
        "0.1.0"
    ));
    assert!(selector_matches("path+file:///tmp/dep", "dep", "1.0.0"));
    assert!(selector_matches("file:///tmp/dep", "dep", "1.0.0"));
    assert!(selector_matches(
        "path+file:///tmp/dup1#dup@0.1.0",
        "dup",
        "0.1.0"
    ));
    assert!(!selector_matches(
        "registry+https://github.com/rust-lang/crates.io-index#0.1.0",
        "crates.io-index",
        "0.1.0"
    ));

    let settings = TestProfile {
        opt_level: Some(OptLevel::Level(1)),
        ..TestProfile::default()
    };
    for unclear in [
        "registry+https://github.com/rust-lang/crates.io-index#0.1.0",
        "file:///",
        "path+file:///tmp/123#0.1.0",
    ] {
        let manifest = format!("[profile.dev.package.'{unclear}']\nopt-level = 2\n");
        let err = planned(&manifest, &settings, &own_graph()).unwrap_err();
        assert!(err.contains(unclear), "expected table name in error: {err}");
    }
}

#[test]
fn absent_project_escape_keeps_top_level_debug_and_split_debuginfo() {
    let mut settings = TestProfile {
        debug: Some(DebugInfo::Level(0)),
        split_debuginfo: Some(fastgate_workspace::config::SplitDebuginfo::Unpacked),
        ..TestProfile::default()
    };
    settings.package.insert(
        "serde".into(),
        PackageProfile {
            debug: Some(ProfileValue::Project),
            split_debuginfo: Some(ProfileValue::Project),
            ..PackageProfile::default()
        },
    );
    let profile = planned("", &settings, &own_graph()).unwrap();
    assert_eq!(profile["debug"].as_integer(), Some(0));
    assert_eq!(profile["split-debuginfo"].as_str(), Some("unpacked"));
    assert!(profile.get("package").is_none(), "{profile}");
}

#[test]
fn two_sided_duplicate_allows_debug_and_split_debuginfo_but_refuses_codegen_units() {
    let manifest = "[profile.dev.package.dup]\nopt-level = 2\n";
    let graph = graph([
        own("own-a"),
        dep("dep", "0.1.0"),
        dep("dup", "0.1.0"),
        build_dep("dup", "0.2.0"),
    ]);

    let deps_debug = TestProfile {
        debug: Some(DebugInfo::Level(0)),
        dependencies: PackageProfile {
            debug: Some(ProfileValue::Value(DebugInfo::Named(
                fastgate_workspace::config::DebugName::LineTablesOnly,
            ))),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    let profile = planned(manifest, &deps_debug, &graph).expect("deps.debug succeeds");
    let text = profile.to_string();
    assert!(text.contains("line-tables-only"), "{text}");

    let mut other_escape = debug_settings();
    other_escape.package.insert(
        "dep".into(),
        PackageProfile {
            debug: Some(ProfileValue::Project),
            ..PackageProfile::default()
        },
    );
    assert!(planned(manifest, &other_escape, &graph).is_ok());

    let deps_cgu = TestProfile {
        debug: Some(DebugInfo::Level(0)),
        dependencies: PackageProfile {
            codegen_units: Some(ProfileValue::Value(std::num::NonZeroU32::new(4).unwrap())),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    let err = planned(manifest, &deps_cgu, &graph).unwrap_err();
    assert!(
        err.contains("codegen-units") && err.contains("dup"),
        "{err}"
    );
}

#[test]
fn git_pkgid_short_form_and_mismatched_folder_url_are_accepted() {
    let manifest = "[profile.dev.package.'git+file:///repos/gdep#1.0.0']\nopt-level = 2\n\
                    [profile.dev.package.'path+file:///odd-dir#0.1.0']\nopt-level = 2\n";
    let graph = graph([own("own-b"), dep("gdep", "1.0.0"), dep("helper", "1.0.0")]);
    let settings = TestProfile {
        debug: Some(DebugInfo::Level(0)),
        dependencies: PackageProfile {
            opt_level: Some(ProfileValue::Value(OptLevel::Level(1))),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    let profile = planned(manifest, &settings, &graph).unwrap();
    let pkgs = profile["package"].as_table().unwrap();
    assert_eq!(pkgs["helper"]["opt-level"].as_integer(), Some(1));
    assert!(
        pkgs.get("gdep").is_none(),
        "gdep keeps project O2: {profile}"
    );
}

#[test]
fn more_specific_versioned_project_beats_shorter_version_prefix() {
    let graph = graph([dep("dup", "0.1.0"), dep("dup", "0.2.0")]);
    let mut settings = TestProfile::default();
    settings.package.insert(
        "dup@0.2".into(),
        PackageProfile {
            opt_level: Some(ProfileValue::Value(OptLevel::Level(3))),
            ..PackageProfile::default()
        },
    );
    settings.package.insert(
        "dup@0.2.0".into(),
        PackageProfile {
            opt_level: Some(ProfileValue::Project),
            ..PackageProfile::default()
        },
    );
    assert!(planned("", &settings, &graph).unwrap().is_empty());
}

/// The text names its file through a hash, so it never moves by one byte.
#[test]
fn every_value_is_written_as_cargo_spells_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(
        root.join("Cargo.toml"),
        "[profile.dev.package.'*']\ndebug = 1\n",
    )
    .unwrap();
    let written = |settings: &TestProfile| {
        written(root, &environment(root), settings, &own_graph())
            .unwrap()
            .expect("generates config")
    };
    use fastgate_workspace::config::{DebugName, SizeMode};
    for (debug, spelled) in [
        (DebugInfo::Level(0), "0"),
        (DebugInfo::Level(1), "1"),
        (DebugInfo::Level(2), "2"),
        (DebugInfo::Flag(false), "false"),
        (DebugInfo::Flag(true), "true"),
        (DebugInfo::Named(DebugName::None), "\"none\""),
        (
            DebugInfo::Named(DebugName::LineDirectivesOnly),
            "\"line-directives-only\"",
        ),
        (
            DebugInfo::Named(DebugName::LineTablesOnly),
            "\"line-tables-only\"",
        ),
        (DebugInfo::Named(DebugName::Limited), "\"limited\""),
        (DebugInfo::Named(DebugName::Full), "\"full\""),
    ] {
        let settings = TestProfile {
            debug: Some(debug),
            incremental: Some(false),
            ..TestProfile::default()
        };
        assert_eq!(
            written(&settings),
            format!(
                "[profile.test]\ndebug = {spelled}\nincremental = false\n\n\
                 [profile.test.package.\"*\"]\ndebug = {spelled}\n"
            )
        );
    }
    for (level, split, opt, mode) in [
        (OptLevel::Level(3), SplitDebuginfo::Off, "3", "off"),
        (
            OptLevel::Size(SizeMode::S),
            SplitDebuginfo::Packed,
            "\"s\"",
            "packed",
        ),
        (
            OptLevel::Size(SizeMode::Z),
            SplitDebuginfo::Unpacked,
            "\"z\"",
            "unpacked",
        ),
    ] {
        let settings = TestProfile {
            split_debuginfo: Some(split),
            dependencies: PackageProfile {
                opt_level: Some(ProfileValue::Value(level)),
                codegen_units: std::num::NonZeroU32::new(16).map(ProfileValue::Value),
                ..PackageProfile::default()
            },
            ..TestProfile::default()
        };
        assert_eq!(
            written(&settings),
            format!(
                "[profile.test]\nsplit-debuginfo = \"{mode}\"\n\n\
                 [profile.test.package.dep]\ncodegen-units = 16\nopt-level = {opt}\n"
            )
        );
    }
}

#[test]
fn clippys_profile_names_each_crate_and_keeps_the_projects_selectors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let manifest = "[profile.dev]\ndebug = 1\n[profile.dev.package.cc]\nopt-level = 1\n";
    std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
    let crates = [("cc", "1.0.0"), ("native", "1.2.3")];
    let asked = |settings: &TestProfile| {
        let crates = crates.map(|(name, version)| (name.to_owned(), version.to_owned()));
        for_clippy(root, root, settings, crates).unwrap()
    };
    let text = asked(&debug_settings()).expect("a value of the tests");
    let wanted = "[profile.dev.package]\ncc.debug = 0\n'native@1.2.3'.debug = 0\n";
    let wanted: Table = wanted.parse().unwrap();
    assert_eq!(text.parse::<Table>().unwrap(), wanted);
    // Without a value of fastgate's, both builds have the project's own.
    assert_eq!(asked(&TestProfile::default()), None);
    let debug = Some(DebugInfo::Level(1));
    let level = TestProfile {
        debug,
        ..TestProfile::default()
    };
    assert_eq!(asked(&level), None);
}
