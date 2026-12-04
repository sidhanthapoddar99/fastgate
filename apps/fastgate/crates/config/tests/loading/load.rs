//! Loading whole project configs from disk: finding the file, the model it builds, and the
//! file, line and key of every fault.

use crate::common::every_key_position;
use fastgate_config::{Find, LoadOptions, Loaded, RunKind};
use fastgate_diag::Diagnostic;
use fastgate_select::{GroupEdges, Name, RuleAction, RuleOrigin, SelectionKind, Tier};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TARGET_ONLY: &str = "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n";
const LEGACY_PROJECT_FILE: &str = "fast-gate.toml";

#[test]
fn stale_project_file_names_the_replacement() {
    let dir = project(&[(LEGACY_PROJECT_FILE, TARGET_ONLY), ("nested/file", "")]);
    let legacy = dir.path().join(LEGACY_PROJECT_FILE);
    for find in [
        Find::Upward(dir.path().join("nested")),
        Find::File(legacy.clone()),
    ] {
        let faults = load(find).expect_err("old config filename is refused");
        let [fault] = faults.as_slice() else {
            panic!("expected one diagnostic, found {faults:?}");
        };
        assert_eq!(fault.code.id, fastgate_diag::codes::config::UNREADABLE.id);
        assert_eq!(fault.location.as_ref().expect("stale path").file, legacy);
        assert!(fault.cause.contains("Rename it to `fastgate.toml`"));
    }
    std::fs::write(dir.path().join("fastgate.toml"), TARGET_ONLY).expect("new file");
    assert!(load(Find::Upward(dir.path().join("nested"))).is_ok());
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A project folder holding these files.
fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }
    dir
}

fn load(find: Find) -> Result<Loaded, Vec<Diagnostic>> {
    fastgate_config::load(&LoadOptions::files_only(find))
}

fn errors(files: &[(&str, &str)]) -> Vec<Diagnostic> {
    let dir = project(files);
    load(Find::Upward(dir.path().into())).expect_err("the config is bad")
}

/// (code, file, line, key) of each diagnostic.
fn places(diags: &[Diagnostic]) -> Vec<(&'static str, String, u32, String)> {
    diags
        .iter()
        .map(|d| {
            let loc = d.location.as_ref().expect("every config error is located");
            (
                d.code.id,
                loc.file.display().to_string(),
                loc.line.expect("a line"),
                loc.key.clone().unwrap_or_default(),
            )
        })
        .collect()
}

fn sample() -> fastgate_config::Config {
    load(Find::Upward(fixture("every-key")))
        .expect("loads")
        .config
}

#[test]
fn a_relative_log_folder_is_the_project_roots() {
    let c = sample();
    assert!(c.log.enabled);
    let dir = c.log.dir.as_deref().expect("a log folder");
    assert!(
        dir.is_absolute() && dir.ends_with("every-key/logs/fastgate"),
        "{}",
        dir.display()
    );
}

#[test]
fn the_sample_with_every_key_loads_its_options() {
    let c = sample();
    assert_eq!(c.project_id.as_deref(), Some("sample"));
    assert_eq!(c.budget, Duration::from_secs(30));
    assert_eq!(c.model.ignore_untracked.len(), 2);
    let api = &c.runs["platform-api"];
    assert_eq!(
        api.kind,
        RunKind::Command {
            argv: vec!["./ctl".into(), "test".into(), "platform-api".into()],
            junit: true,
            threads: None,
            presubmit: None,
        }
    );
    assert_eq!(api.budget, Some(Duration::from_secs(120)));
    assert_eq!(api.needs, ["stage-registry"]);
    assert_eq!(api.timeout, Duration::from_secs(20 * 60));
    assert_eq!(
        c.runs["web-frontend"].timeout,
        fastgate_config::DEFAULT_TIMEOUT
    );
    assert_eq!(
        c.steps["stage-registry"].timeout,
        Duration::from_secs(5 * 60)
    );
    assert_eq!(api.wrap, ["scripts/common/memory-scope.sh", "--"]);
    let RunKind::Nextest(n) = &c.runs["gateway-crates"].kind else {
        panic!("gateway-crates is a nextest target");
    };
    assert_eq!(n.build.manifest, "apps/agent-gateway/Cargo.toml");
    assert_eq!(
        c.runs["gateway-crates"].budget,
        Some(Duration::from_secs(30))
    );
    assert_eq!(c.steps["stage-registry"].argv[0], "bun");
}

#[test]
fn native_result_reuse_requires_explicit_project_settings() {
    let enabled = sample();
    assert!(enabled.deterministic_apart_from_traced_inputs);
    assert_eq!(
        enabled.result_cache_clock_ttl,
        Some(Duration::from_secs(300))
    );

    let dir = project(&[("fastgate.toml", TARGET_ONLY)]);
    let config = load(Find::Upward(dir.path().into())).unwrap().config;
    assert!(!config.deterministic_apart_from_traced_inputs);
    assert_eq!(config.result_cache_clock_ttl, None);

    let invalid = format!("[project]\nresult-cache-clock-ttl = \"0s\"\n{TARGET_ONLY}");
    let diagnostics = errors(&[("fastgate.toml", &invalid)]);
    assert_eq!(places(&diagnostics)[0].3, "project.result-cache-clock-ttl");
}

#[test]
fn command_threads_are_positive_when_set() {
    let dir = project(&[("fastgate.toml", TARGET_ONLY)]);
    let loaded = load(Find::Upward(dir.path().into())).expect("default command");
    assert_eq!(loaded.config.runs["t"].kind.command_width(), None);

    let wide = format!("{TARGET_ONLY}threads = 3\n");
    let dir = project(&[("fastgate.toml", &wide)]);
    let loaded = load(Find::Upward(dir.path().into())).expect("wide command");
    assert_eq!(loaded.config.runs["t"].kind.command_width(), Some(3));

    for value in ["0", "-1", "4294967296", "\"3\""] {
        let invalid = format!("{TARGET_ONLY}threads = {value}\n");
        let diags = errors(&[("fastgate.toml", &invalid)]);
        assert_eq!(places(&diags)[0].3, "target.t.threads");
    }
}

#[test]
fn a_target_cannot_override_its_lease_width() {
    for target in [
        TARGET_ONLY,
        "[target.t]\nrunner = 'rust'\n",
        "[target.t]\nrung = 'lint'\nrunner = 'ruff'\nversion = '0.15.1'\n",
    ] {
        let config = format!("{target}env.FASTGATE_LEASE_THREADS = '9'\n");
        let diags = errors(&[("fastgate.toml", &config)]);
        assert!(
            places(&diags)
                .iter()
                .any(|(_, _, _, key)| key == "target.t.env.FASTGATE_LEASE_THREADS")
        );
    }
}

#[test]
fn neither_a_target_nor_prepare_can_override_lease_bindings() {
    let bindings = [
        "FASTGATE_LEASE",
        "FASTGATE_LEASE_THREADS",
        "FASTGATE_LEASE_MEMORY",
        "FASTGATE_LEASE_SLOTS",
        "FASTGATE_LEASE_FUTURE",
    ];
    let env = bindings
        .map(|key| format!("env.{key} = 'forged'\n"))
        .concat();
    let config =
        format!("{TARGET_ONLY}needs = ['prepare']\n{env}[step.prepare]\ncommand = ['true']\n{env}");
    let invalid = places(&errors(&[("fastgate.toml", &config)]));
    for location in ["target.t.env", "step.prepare.env"] {
        for key in bindings {
            let path = format!("{location}.{key}");
            assert!(
                invalid.iter().any(|(_, _, _, key)| *key == path),
                "{invalid:?}"
            );
        }
    }
}

#[test]
fn rust_targets_take_shared_cargo_selectors_and_reject_foreign_keys() {
    let c = sample();
    let RunKind::Nextest(rust) = &c.runs["cargo"].kind else {
        panic!("Rust target uses the project runner");
    };
    assert_eq!(rust.build.manifest, "Cargo.toml");
    assert_eq!(rust.threads.map(|n| n.get()), Some(4));
    assert_eq!(rust.build.profile.as_deref(), Some("verification-native"));
    assert_eq!(
        rust.build.targets,
        fastgate_config::RustTargets {
            lib: true,
            bins: true,
            tests: true,
            named: vec!["integration".into()],
        }
    );

    for (runner, keys, key) in [
        ("rust", "doc = true\nlib = true", "doc"),
        ("rust", "threads = 0", "threads"),
        ("command", "command = ['true']\nbins = false", "bins"),
    ] {
        let config = format!("[target.t]\nrunner = '{runner}'\n{keys}\n");
        let diags = errors(&[("fastgate.toml", &config)]);
        assert!(
            places(&diags)
                .iter()
                .any(|(_, _, _, loc)| loc == &format!("target.t.{key}")),
            "{config}: {diags:?}"
        );
    }
    let config =
        "[defaults]\nrust-runner = 'cargo-test'\n[target.t]\nrunner = 'rust'\nfilter = 'test(foo)'";
    let diags = errors(&[("fastgate.toml", config)]);
    assert!(
        places(&diags)
            .iter()
            .any(|(_, _, line, loc)| *line == 5 && loc == "target.t.filter")
    );
}

#[test]
fn rust_runner_precedence_is_shared_with_config_show() {
    use fastgate_config::{Source, show};
    let target = "[target.t]\nrunner = 'rust'\n";
    let dir = project(&[("fastgate.toml", target)]);
    let home = project(&[]);
    let mut opts = LoadOptions::files_only(Find::Upward(dir.path().into()));
    opts.home = Some(home.path().into());
    let read = || {
        let loaded = fastgate_config::load(&opts).expect("valid runner setting");
        let row = show::effective(&loaded)
            .into_iter()
            .find(|row| row.key == "defaults.rust-runner")
            .expect("config show row");
        (loaded.config.runs["t"].kind.clone(), row)
    };
    let (kind, row) = read();
    assert!(matches!(kind, RunKind::Nextest(_)));
    assert_eq!(row.value, "fastgate");
    assert_eq!(row.source, Source::Default);

    let global = home.path().join("fastgate.toml");
    std::fs::write(&global, "[defaults]\nrust-runner = 'cargo-test'\n").unwrap();
    let (kind, row) = read();
    assert!(matches!(kind, RunKind::CargoTest(_)));
    assert_eq!(row.value, "cargo-test");
    assert_eq!(row.source.file(), Some(global.as_path()));

    std::fs::write(
        dir.path().join("fastgate.toml"),
        format!("[defaults]\nrust-runner = 'nextest'\n{target}"),
    )
    .unwrap();
    let (kind, row) = read();
    assert!(matches!(kind, RunKind::Nextest(_)));
    assert_eq!(row.value, "nextest");
    assert_eq!(row.source.file(), Some(Path::new("fastgate.toml")));
    assert_eq!(row.overrides[0].value, "cargo-test");
    assert_eq!(row.overrides[0].source.file(), Some(global.as_path()));
}

#[test]
fn old_rust_runner_names_point_to_the_setting_and_the_line_to_replace() {
    let config = "[target.rust]\nrunner = 'nextest'\n[target.parts]\nrunner = 'parts'\nparts = ['leaf']\n[target.leaf]\nrunner = 'cargo-test'\nselection = 'opt-in'\n";
    let diagnostics = errors(&[("fastgate.toml", config)]);
    for (line, key) in [(2, "target.rust.runner"), (7, "target.leaf.runner")] {
        let diagnostic = diagnostics
            .iter()
            .find(|d| {
                d.location.as_ref().is_some_and(|at| {
                    at.file == Path::new("fastgate.toml")
                        && at.line == Some(line)
                        && at.key.as_deref() == Some(key)
                })
            })
            .unwrap_or_else(|| panic!("missing diagnostic at {key}: {diagnostics:?}"));
        assert!(
            diagnostic.cause.contains("[defaults] rust-runner"),
            "{diagnostic:?}"
        );
        assert!(
            diagnostic.cause.contains("runner = \"rust\""),
            "{diagnostic:?}"
        );
    }
}

#[test]
fn ordered_parts_only_name_distinct_opt_in_leaf_targets() {
    let c = sample();
    assert_eq!(
        c.runs["mixed"].kind,
        RunKind::Parts(vec!["cargo".into(), "gateway-crates".into()])
    );
    for (parts, leaf_selection, why) in [
        ("['missing']", "opt-in", "no target declaration"),
        ("['leaf', 'leaf']", "opt-in", "appears twice"),
        ("['leaf']", "default", "must have"),
        ("['self']", "opt-in", "itself a target with parts"),
        ("[]", "opt-in", "at least one part"),
    ] {
        let config = format!(
            "[target.self]\nrunner = 'parts'\nparts = {parts}\n\
             [target.leaf]\nrunner = 'command'\ncommand = ['true']\nselection = '{leaf_selection}'\n"
        );
        let ds = errors(&[("fastgate.toml", &config)]);
        assert!(ds.iter().any(|d| d.cause.contains(why)), "{ds:?}");
    }
}

#[test]
fn explicit_rules_come_in_file_order_then_one_rule_per_owns() {
    let m = sample().model;
    let origins: Vec<_> = m.rules.iter().map(|r| r.origin.clone()).collect();
    let owns = |t: &str| RuleOrigin::Owns { target: t.into() };
    let explicit = RuleOrigin::Explicit;
    assert_eq!(
        origins,
        [
            explicit.clone(),
            explicit.clone(),
            explicit.clone(),
            explicit,
            owns("agent-protocol"),
            owns("platform-api"),
        ]
    );
    assert_eq!(m.rules[1].action, RuleAction::Ignore);
    assert_eq!(m.rules[2].except[0].glob, "apps/**");
    assert_eq!(
        m.rules[0].action,
        RuleAction::Owner("agent-protocol".into())
    );
}

#[test]
fn every_rule_and_pattern_knows_its_place() {
    let m = sample().model;
    let first = &m.rules[0];
    let path = r#""apps/packages/agent-protocol/README.md""#;
    let rule = format!("[[rule]]\npaths = [{path}]");
    assert_eq!(first.source.file, Path::new("fastgate.toml"));
    assert_eq!(
        first.source.line,
        Some(every_key_position(&rule, "[[rule]]").0)
    );
    assert_eq!(
        first.paths[0].source.line,
        Some(every_key_position(path, path).0)
    );
    assert_eq!(
        first.paths[0].source.key.as_deref(),
        Some("rule[0].paths[0]")
    );
    assert_eq!(
        m.rules[5].source.key.as_deref(),
        Some("target.platform-api.owns")
    );
    let read = r#""apps/packages/web-shared/api/fixtures/project-events.json""#;
    assert_eq!(
        m.targets["platform-api"].reads[0].source.line,
        Some(every_key_position(read, read).0)
    );
}

fn names(list: &[Name]) -> Vec<&str> {
    list.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn groups_and_targets_take_their_keys_and_defaults() {
    let m = sample().model;
    let GroupEdges::Selects(selects) = &m.groups["web-editor"].edges else {
        panic!("web-editor selects");
    };
    assert_eq!(names(selects), ["web-frontend"]);
    let api = &m.targets["platform-api"];
    assert_eq!(api.tier, Tier::Heavy);
    assert_eq!(names(&api.reaches), ["agent-protocol"]);
    assert_eq!(m.targets["agent-protocol"].tier, Tier::Fast);
    let frontend = &m.targets["web-frontend"];
    assert_eq!(frontend.selection, SelectionKind::Affected);
    assert_eq!(names(&frontend.covered_by), ["web-browser"]);
    assert_eq!(m.targets["web-browser"].selection, SelectionKind::OptIn);
}

#[test]
fn the_file_is_found_from_a_folder_below_the_root() {
    let dir = project(&[
        (
            "fastgate.toml",
            "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
        ),
        ("apps/x/.keep", ""),
    ]);
    let loaded = load(Find::Upward(dir.path().join("apps/x"))).expect("loads");
    assert_eq!(loaded.root, dir.path());
    let named = load(Find::File(dir.path().join("fastgate.toml"))).expect("loads");
    assert_eq!(named.root, dir.path());
}

#[test]
fn no_file_is_its_own_error() {
    let dir = project(&[]);
    let err = load(Find::Upward(dir.path().into())).expect_err("no file");
    assert_eq!(err[0].code.id, "FG2001");
}

#[test]
fn every_kind_of_fault_names_its_file_line_and_key() {
    let text = r#"[defaults]
budget = "30"
tier = "warm"

[[rule]]
paths = ["a/**"]

[[rule]]
paths = ["b/**"]
owner = "t"
ignore = true

[[rule]]
paths = []
owner = "t"

[group.g]
description = "no edges"

[target.t]
runner = "command"
reaches = "u"

[target.u]
runner = "command"
ownz = ["u/**"]

[target."@bad"]
runner = "command"
command = ["x"]
"#;
    // Every fault comes in one pass: the read faults, then what the merged model shows about the
    // entries that read cleanly. Target `t` did not read cleanly, so its missing command waits.
    let read = errors(&[("fastgate.toml", text)]);
    assert_eq!(
        places(&read),
        [
            ("FG2013", "fastgate.toml".into(), 3, "defaults.tier".into()),
            (
                "FG2011",
                "fastgate.toml".into(),
                22,
                "target.t.reaches".into()
            ),
            ("FG2010", "fastgate.toml".into(), 26, "target.u.ownz".into()),
            (
                "FG2014",
                "fastgate.toml".into(),
                2,
                "defaults.budget".into()
            ),
            ("FG2015", "fastgate.toml".into(), 5, "rule[0]".into()),
            ("FG2015", "fastgate.toml".into(), 8, "rule[1]".into()),
            ("FG2013", "fastgate.toml".into(), 13, "rule[2]".into()),
            ("FG2016", "fastgate.toml".into(), 17, "group.g".into()),
            (
                "FG2020",
                "fastgate.toml".into(),
                28,
                "target.\"@bad\"".into()
            ),
            (
                "FG2012",
                "fastgate.toml".into(),
                24,
                "target.u.command".into()
            ),
        ]
    );
    // Fixed, target `t` reads cleanly, and its missing command shows.
    let text = text
        .replace("tier = \"warm\"", "tier = \"fast\"")
        .replace("reaches = \"u\"", "reaches = [\"u\"]")
        .replace("ownz", "owns");
    let resolved = errors(&[("fastgate.toml", &text)]);
    assert_eq!(
        places(&resolved),
        [
            (
                "FG2014",
                "fastgate.toml".into(),
                2,
                "defaults.budget".into()
            ),
            ("FG2015", "fastgate.toml".into(), 5, "rule[0]".into()),
            ("FG2015", "fastgate.toml".into(), 8, "rule[1]".into()),
            ("FG2013", "fastgate.toml".into(), 13, "rule[2]".into()),
            ("FG2016", "fastgate.toml".into(), 17, "group.g".into()),
            (
                "FG2020",
                "fastgate.toml".into(),
                28,
                "target.\"@bad\"".into()
            ),
            (
                "FG2012",
                "fastgate.toml".into(),
                20,
                "target.t.command".into()
            ),
            (
                "FG2012",
                "fastgate.toml".into(),
                24,
                "target.u.command".into()
            ),
        ]
    );
}

#[test]
fn a_syntax_error_is_located() {
    let err = errors(&[("fastgate.toml", "[target.t]\nrunner = \n")]);
    assert_eq!(places(&err)[0].0, "FG2003");
    assert_eq!(places(&err)[0].2, 2);
}

#[test]
fn the_walk_up_stops_at_the_checkout_root() {
    for git in [".git/HEAD", ".git"] {
        let dir = project(&[
            ("fastgate.toml", TARGET_ONLY),
            (&format!("inner/{git}"), ""),
            ("inner/src/.keep", ""),
        ]);
        let err =
            load(Find::Upward(dir.path().join("inner/src"))).expect_err("a parent checkout's file");
        assert_eq!(err[0].code.id, "FG2001", "{git}");
        assert!(err[0].cause.contains("checkout root"), "{}", err[0].cause);
        // `--config` still reaches any file.
        assert!(load(Find::File(dir.path().join("fastgate.toml"))).is_ok());
    }
}

#[test]
fn every_explain_hint_names_a_key_explain_knows() {
    let text = "[defaults]\ntier = \"warm\"\nbudgte = \"5s\"\n[[rule]]\npaths = \"a\"\nowner = \"t\"\n\
                [target.t]\nrunner = \"command\"\nreaches = 1\n[target.\"web.app\"]\nrunner = \"command\"\nownz = []\n";
    let diags = errors(&[("fastgate.toml", text)]);
    let hints: Vec<&str> = diags
        .iter()
        .filter_map(|d| d.next.as_deref()?.strip_prefix("fastgate config explain "))
        .collect();
    assert!(hints.len() >= 4, "{diags:#?}");
    for key in hints {
        fastgate_config::explain::explain(key).unwrap_or_else(|e| panic!("{key}: {}", e.cause));
    }
}

#[test]
fn whole_unit_tool_options_are_refused_with_the_unit_and_source() {
    let errors = errors(&[(
        "fastgate.toml",
        "[target.python-types]\nrung = \"typecheck\"\nrunner = \"mypy\"\nversion = \"2.4.1\"\nreads = [\"**/*.py\"]\nargs = [\"--strict\"]\n",
    )]);
    let fault = errors
        .iter()
        .find(|d| d.code.id == "FG9008")
        .expect("unit fault");
    assert!(fault.cause.contains("python-types"));
    assert!(fault.cause.contains("takes no args"));
    let location = fault.location.as_ref().expect("source");
    assert_eq!(location.line, Some(6));
    assert!(
        location
            .key
            .as_deref()
            .is_some_and(|key| key.starts_with("target.python-types.args")),
        "{location:?}"
    );
}

#[test]
fn a_typescript_project_file_is_typed_config_for_the_unit() {
    let dir = project(&[(
        "fastgate.toml",
        "[target.web-types]\nrung = \"typecheck\"\nrunner = \"tsc\"\nroot = \"web\"\nproject-file = \"ts/strict.json\"\nversion = \"7.0.2\"\nreads = [\"**/*.ts\"]\n",
    )]);
    let config = load(Find::Upward(dir.path().into()))
        .expect("typed unit")
        .config;
    let check = &config.checks["web-types"];
    assert_eq!(check.unit.root, "web");
    assert_eq!(check.unit.project_file.as_deref(), Some("ts/strict.json"));
    assert!(config.runs.is_empty());
}

#[test]
fn an_oxlint_lint_unit_refuses_type_check_only_mode() {
    // That mode skips the lint rules, so the unit's count of checked files proves no lint ran.
    let unit = |arg: &str| {
        format!(
            "[target.web-lint]\nrung = \"lint\"\nrunner = \"oxlint\"\npaths = [\"src/**\"]\nreads = [\"src/**\"]\nversion = \"1.95.0\"\nargs = [\"{arg}\"]\n"
        )
    };
    let dir = project(&[("fastgate.toml", &unit("--max-warnings=0"))]);
    assert!(load(Find::Upward(dir.path().into())).is_ok());
    for arg in ["--type-check-only", "--Type-Check-Only"] {
        let errors = errors(&[("fastgate.toml", &unit(arg))]);
        let fault = errors
            .iter()
            .find(|d| d.code.id == "FG9008")
            .unwrap_or_else(|| panic!("{arg}: {errors:#?}"));
        assert!(fault.cause.contains("web-lint"), "{}", fault.cause);
        assert!(fault.cause.contains("--type-check-only"), "{}", fault.cause);
    }
}
