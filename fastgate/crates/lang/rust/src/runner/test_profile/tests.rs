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

fn own_graph() -> CrateGraph {
    CrateGraph {
        crates: vec![
            CrateInfo {
                id: "a#0.1.0".into(),
                name: "a".into(),
                version: "0.1.0".into(),
                is_own: true,
                is_proc_macro: false,
                is_target_dep: false,
            },
            CrateInfo {
                id: "b#0.1.0".into(),
                name: "b".into(),
                version: "0.1.0".into(),
                is_own: true,
                is_proc_macro: false,
                is_target_dep: false,
            },
            CrateInfo {
                id: "dep#1.0.0".into(),
                name: "dep".into(),
                version: "1.0.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
            CrateInfo {
                id: "bdep#0.5.0".into(),
                name: "bdep".into(),
                version: "0.5.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: false,
            },
        ],
        has_full_graph: true,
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
    let text = config(
        root,
        root,
        &environment(&home),
        &debug_settings(),
        &own_graph(),
    )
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
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(
        root.join("Cargo.toml"),
        "[profile.dev.package.'*']\nopt-level = 1\n[profile.dev.package.'b:0.1.0']\nopt-level = 1\n",
    )
    .unwrap();
    let settings = TestProfile {
        opt_level: Some(OptLevel::Level(0)),
        ..TestProfile::default()
    };
    let text = config(root, root, &environment(root), &settings, &own_graph())
        .unwrap()
        .expect("generates config");
    let doc: Value = toml::from_str(&text).unwrap();
    let profile = doc["profile"]["test"].as_table().unwrap();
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
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(
        root.join("Cargo.toml"),
        "[profile.dev.package.'b:0.1.0']\nopt-level = 1\n",
    )
    .unwrap();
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
    let text = config(root, root, &environment(root), &settings, &own_graph())
        .unwrap()
        .expect("generates config");
    let doc: Value = toml::from_str(&text).unwrap();
    let packages = doc["profile"]["test"]["package"].as_table().unwrap();
    assert_eq!(packages["b:0.1.0"]["opt-level"].as_integer(), Some(0));
    assert!(!packages.contains_key("b"));
    assert_eq!(packages["dep"]["opt-level"].as_integer(), Some(2));
    assert_eq!(packages["dep"]["split-debuginfo"].as_str(), Some("off"));
    assert!(!packages.contains_key("bdep"));
}

#[test]
fn debug_project_escape_on_dependencies_keeps_root_unset() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    let settings = TestProfile {
        debug: Some(DebugInfo::Level(0)),
        dependencies: PackageProfile {
            debug: Some(ProfileValue::Project),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    let text = config(root, root, &environment(root), &settings, &own_graph())
        .unwrap()
        .expect("generates config");
    let doc: Value = toml::from_str(&text).unwrap();
    let profile = doc["profile"]["test"].as_table().unwrap();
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
            file: "fastgate.toml".into(),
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
    let error = config(root, root, &env, &debug_settings(), &own_graph()).unwrap_err();
    assert!(error.contains("config.toml"), "{error}");

    // Cargo ignores uppercase `CARGO_PROFILE_DEV_PACKAGE_DEP_OPT_LEVEL`, so fastgate does too.
    std::fs::write(root.join("config.toml"), "").unwrap();
    env.insert("CARGO_PROFILE_DEV_PACKAGE_DEP_OPT_LEVEL".into(), "3".into());
    assert!(config(root, root, &env, &debug_settings(), &own_graph()).is_ok());

    // Cargo honors exact-case `CARGO_PROFILE_DEV_PACKAGE_<sel>_<FIELD>` only when config.toml
    // defines `[profile.dev.package.<sel>]`: allowed when no explicit key touches that crate+field,
    // refused when fastgate explicitly sets that same crate and field.
    std::fs::write(root.join("config.toml"), "[profile.dev.package.a]\n").unwrap();
    let active = "CARGO_PROFILE_DEV_PACKAGE_a_OPT_LEVEL";
    env.insert(active.into(), "3".into());
    assert!(config(root, root, &env, &debug_settings(), &own_graph()).is_ok());
    let mut opt_settings = debug_settings();
    opt_settings.opt_level = Some(OptLevel::Level(1));
    let error = config(root, root, &env, &opt_settings, &own_graph()).unwrap_err();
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
        config(root, root, &env, &settings, &graph)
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
    let error = config(root, root, &env, &debug_settings(), &own_graph()).unwrap_err();
    assert!(
        error.contains("profile.test.inherits") && error.contains("Cargo.toml"),
        "{error}"
    );
    std::fs::write(&manifest, "").unwrap();
    env.insert("CARGO_PROFILE_TEST_INHERITS".into(), "".into());
    let error = config(root, root, &env, &debug_settings(), &own_graph()).unwrap_err();
    assert!(
        error.contains("CARGO_PROFILE_TEST_INHERITS") && error.contains("nonempty"),
        "{error}"
    );
}

#[test]
fn proc_macro_workspace_member_is_left_out_of_wide_opt_and_escaped_debug() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    let mut graph = own_graph();
    graph.crates.push(CrateInfo {
        id: "own-m#0.1.0".into(),
        name: "own-m".into(),
        version: "0.1.0".into(),
        is_own: true,
        is_proc_macro: true,
        is_target_dep: false,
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
    let text = config(root, root, &environment(root), &settings, &graph)
        .unwrap()
        .expect("generates config");
    let doc: Value = toml::from_str(&text).unwrap();
    let packages = doc["profile"]["test"]["package"].as_table().unwrap();
    assert!(packages.contains_key("a"), "{text}");
    assert!(
        !packages.contains_key("own-m"),
        "proc-macro member must stay on build-override: {text}"
    );
}

#[test]
fn versioned_and_bare_package_tables_join_field_by_field_and_refuse_conflicting_bare_project_table()
{
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    let dup_graph = CrateGraph {
        crates: vec![
            CrateInfo {
                id: "path+file:///w/dup1#dup@0.1.0".into(),
                name: "dup".into(),
                version: "0.1.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
            CrateInfo {
                id: "path+file:///w/dup2#dup@0.2.0".into(),
                name: "dup".into(),
                version: "0.2.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
        ],
        has_full_graph: true,
    };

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
    let text = config(root, root, &environment(root), &settings, &dup_graph)
        .unwrap()
        .expect("generates config");
    let doc: Value = toml::from_str(&text).unwrap();
    let packages = doc["profile"]["test"]["package"].as_table().unwrap();
    assert_eq!(packages["dup@0.1.0"]["debug"].as_integer(), Some(0));
    assert!(packages["dup@0.1.0"].get("opt-level").is_none(), "{text}");
    assert_eq!(packages["dup@0.2.0"]["debug"].as_integer(), Some(0));
    assert_eq!(packages["dup@0.2.0"]["opt-level"].as_integer(), Some(3));

    // Bare project selector covering versions that need different values -> error.
    std::fs::write(
        root.join("Cargo.toml"),
        "[profile.dev.package.dup]\nopt-level = 1\n",
    )
    .unwrap();
    let mut conflict = TestProfile::default();
    conflict.package.insert(
        "dup@0.1.0".into(),
        PackageProfile {
            opt_level: Some(ProfileValue::Value(OptLevel::Level(3))),
            ..PackageProfile::default()
        },
    );
    let err = config(root, root, &environment(root), &conflict, &dup_graph).unwrap_err();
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

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let settings = TestProfile {
        opt_level: Some(OptLevel::Level(1)),
        ..TestProfile::default()
    };
    for unclear in [
        "registry+https://github.com/rust-lang/crates.io-index#0.1.0",
        "file:///",
        "path+file:///tmp/123#0.1.0",
    ] {
        std::fs::write(
            root.join("Cargo.toml"),
            format!("[profile.dev.package.'{unclear}']\nopt-level = 2\n"),
        )
        .unwrap();
        let err = config(root, root, &environment(root), &settings, &own_graph()).unwrap_err();
        assert!(err.contains(unclear), "expected table name in error: {err}");
    }
}

#[test]
fn absent_project_escape_keeps_top_level_debug_and_split_debuginfo() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("Cargo.toml"), "").unwrap();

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
    let text = config(root, root, &environment(root), &settings, &own_graph())
        .unwrap()
        .expect("generates config");
    let doc: Value = toml::from_str(&text).unwrap();
    assert_eq!(doc["profile"]["test"]["debug"].as_integer(), Some(0));
    assert_eq!(
        doc["profile"]["test"]["split-debuginfo"].as_str(),
        Some("unpacked")
    );
    assert!(doc["profile"]["test"].get("package").is_none(), "{text}");
}

#[test]
fn two_sided_duplicate_allows_debug_and_split_debuginfo_but_refuses_codegen_units() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(
        root.join("Cargo.toml"),
        "[profile.dev.package.dup]\nopt-level = 2\n",
    )
    .unwrap();
    let graph = CrateGraph {
        crates: vec![
            plan::CrateInfo {
                id: "path+file:///own-a#0.1.0".into(),
                name: "own-a".into(),
                version: "0.1.0".into(),
                is_own: true,
                is_proc_macro: false,
                is_target_dep: false,
            },
            plan::CrateInfo {
                id: "path+file:///dep#0.1.0".into(),
                name: "dep".into(),
                version: "0.1.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
            plan::CrateInfo {
                id: "path+file:///dup1#dup@0.1.0".into(),
                name: "dup".into(),
                version: "0.1.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
            plan::CrateInfo {
                id: "path+file:///dup2#dup@0.2.0".into(),
                name: "dup".into(),
                version: "0.2.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: false,
            },
        ],
        has_full_graph: true,
    };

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
    let text = config(root, root, &environment(root), &deps_debug, &graph)
        .unwrap()
        .expect("deps.debug succeeds");
    assert!(text.contains("line-tables-only"), "{text}");

    let mut other_escape = debug_settings();
    other_escape.package.insert(
        "dep".into(),
        PackageProfile {
            debug: Some(ProfileValue::Project),
            ..PackageProfile::default()
        },
    );
    assert!(config(root, root, &environment(root), &other_escape, &graph).is_ok());

    let deps_cgu = TestProfile {
        debug: Some(DebugInfo::Level(0)),
        dependencies: PackageProfile {
            codegen_units: Some(ProfileValue::Value(std::num::NonZeroU32::new(4).unwrap())),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    let err = config(root, root, &environment(root), &deps_cgu, &graph).unwrap_err();
    assert!(
        err.contains("codegen-units") && err.contains("dup"),
        "{err}"
    );
}

#[test]
fn git_pkgid_short_form_and_mismatched_folder_url_are_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(
        root.join("Cargo.toml"),
        "[profile.dev.package.'git+file:///repos/gdep#1.0.0']\nopt-level = 2\n\
         [profile.dev.package.'path+file:///odd-dir#0.1.0']\nopt-level = 2\n",
    )
    .unwrap();
    let graph = CrateGraph {
        crates: vec![
            plan::CrateInfo {
                id: "path+file:///odd-dir#own-b@0.1.0".into(),
                name: "own-b".into(),
                version: "0.1.0".into(),
                is_own: true,
                is_proc_macro: false,
                is_target_dep: false,
            },
            plan::CrateInfo {
                id: "git+file:///repos/gdep#1.0.0".into(),
                name: "gdep".into(),
                version: "1.0.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
            plan::CrateInfo {
                id: "git+file:///repos/gdep#helper@1.0.0".into(),
                name: "helper".into(),
                version: "1.0.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
        ],
        has_full_graph: true,
    };
    let settings = TestProfile {
        debug: Some(DebugInfo::Level(0)),
        dependencies: PackageProfile {
            opt_level: Some(ProfileValue::Value(OptLevel::Level(1))),
            ..PackageProfile::default()
        },
        ..TestProfile::default()
    };
    let text = config(root, root, &environment(root), &settings, &graph)
        .unwrap()
        .expect("generates config");
    let doc: Value = toml::from_str(&text).unwrap();
    let pkgs = doc["profile"]["test"]["package"].as_table().unwrap();
    assert_eq!(pkgs["helper"]["opt-level"].as_integer(), Some(1));
    assert!(pkgs.get("gdep").is_none(), "gdep keeps project O2: {text}");
}

#[test]
fn more_specific_versioned_project_beats_shorter_version_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    std::fs::write(root.join("Cargo.toml"), "").unwrap();
    let graph = CrateGraph {
        crates: vec![
            plan::CrateInfo {
                id: "path+file:///dup1#dup@0.1.0".into(),
                name: "dup".into(),
                version: "0.1.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
            plan::CrateInfo {
                id: "path+file:///dup2#dup@0.2.0".into(),
                name: "dup".into(),
                version: "0.2.0".into(),
                is_own: false,
                is_proc_macro: false,
                is_target_dep: true,
            },
        ],
        has_full_graph: true,
    };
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
    assert!(
        config(root, root, &environment(root), &settings, &graph)
            .unwrap()
            .is_none()
    );
}
