//! Loading whole project configs from disk: finding the file, the model it builds, and the
//! file, line and key of every fault.

use crate::config::common::{LANE, Setup, every_key_position, write};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, RunKind, show};
use fastgate_workspace::select::{GroupEdges, Name, RuleAction, RuleOrigin, SelectionKind, Tier};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TARGET_ONLY: &str = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n";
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
    fastgate_workspace::config::migrate::write_test_project(
        dir.path().join("fastgate.toml"),
        TARGET_ONLY,
    )
    .expect("new file");
    assert!(load(Find::Upward(dir.path().join("nested"))).is_ok());
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/config/fixtures")
        .join(name)
}

/// A project folder holding these files.
fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    write(dir.path(), files);
    dir
}

fn load(find: Find) -> Result<Loaded, Vec<Diagnostic>> {
    fastgate_workspace::config::load(&LoadOptions::files_only(find))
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

fn sample() -> fastgate_workspace::config::Config {
    load(Find::Upward(fixture("every-key")))
        .expect("loads")
        .config
}

#[test]
fn intelligence_config_is_opt_in_and_reported_in_effective_config() {
    let legacy = project(&[("fastgate.toml", TARGET_ONLY)]);
    let loaded = load(Find::Upward(legacy.path().into())).unwrap();
    assert!(!loaded.project.beta.intelligence.enabled);
    let loaded = load(Find::Upward(fixture("every-key"))).unwrap();
    assert!(loaded.project.beta.intelligence.enabled);
    assert!(show::effective(&loaded).iter().any(|row| {
        row.key == "beta.intelligence.enabled" && row.value.as_bool() == Some(true)
    }));
}

#[test]
fn intelligence_config_validates_each_layer() {
    let local = "[beta.intelligence]\nenabled = true\n";
    for (key, value) in [("enabled", "'yes'"), ("unknown", "true")] {
        let main = format!("{TARGET_ONLY}\n[beta.intelligence]\n{key} = {value}\n");
        let faults = places(&errors(&[
            ("fastgate.toml", &main),
            ("fastgate.local.toml", local),
        ]));
        let expected = format!("beta.intelligence.{key}");
        assert!(
            faults.iter().any(|(_, file, _, found)| {
                file.ends_with("fastgate.toml") && found == &expected
            }),
            "{faults:?}"
        );
    }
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
            parallel: None,
        }
    );
    assert_eq!(api.budget, Some(Duration::from_secs(120)));
    assert_eq!(api.needs, ["stage-registry"]);
    assert_eq!(api.timeout, Duration::from_secs(20 * 60));
    assert_eq!(
        c.runs["web-frontend"].timeout,
        fastgate_workspace::config::DEFAULT_TIMEOUT
    );
    assert_eq!(
        c.steps["stage-registry"].timeout,
        Duration::from_secs(5 * 60)
    );
    assert_eq!(api.wrap, ["scripts/common/memory-scope.sh", "--"]);
    let RunKind::Rust(n) = &c.runs["gateway-crates"].kind else {
        panic!("gateway-crates is a built-in Rust target");
    };
    // The runner gets the platform's own spelling; a path compares by its components.
    assert_eq!(
        Path::new(&n.build.manifest),
        Path::new("apps/agent-gateway/Cargo.toml")
    );
    assert_eq!(
        c.runs["gateway-crates"].budget,
        Some(Duration::from_secs(30))
    );
    assert_eq!(c.steps["stage-registry"].argv[0], "bun");
}

#[test]
fn a_command_uses_one_thread_unless_it_says_that_it_reads_its_number() {
    let dir = project(&[("fastgate.toml", TARGET_ONLY)]);
    let loaded = load(Find::Upward(dir.path().into())).expect("default command");
    assert!(!loaded.config.runs["t"].kind.parallel());

    let wide = format!("{TARGET_ONLY}parallel = true\n");
    let dir = project(&[("fastgate.toml", &wide)]);
    let loaded = load(Find::Upward(dir.path().into())).expect("wide command");
    assert!(loaded.config.runs["t"].kind.parallel());

    for value in ["0", "-1", "3", "\"yes\""] {
        let invalid = format!("{TARGET_ONLY}parallel = {value}\n");
        let diags = errors(&[("fastgate.toml", &invalid)]);
        assert_eq!(places(&diags)[0].3, "target.t.parallel");
    }
}

#[test]
fn a_target_cannot_override_its_lease_width() {
    for target in [
        TARGET_ONLY,
        "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'rust'\n",
        "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrung = 'lint'\nrunner = 'ruff'\nversion = '0.15.1'\n",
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
fn rust_case_prefixes_select_native_modules() {
    let config = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner='rust'\n\
                  test=['integration']\nrun-ignored='only'\ncase-prefixes=['db::user::','archive::']\n";
    let dir = project(&[("fastgate.toml", config)]);
    let loaded = load(Find::Upward(dir.path().into())).expect("two ignored test modules");
    let RunKind::Rust(settings) = &loaded.config.runs["t"].kind else {
        panic!("expected a Rust target");
    };
    assert_eq!(settings.case_prefixes, ["archive::", "db::user::"]);
}

#[test]
fn rust_case_prefixes_require_distinct_module_paths_and_a_native_harness() {
    let base = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner='rust'\n";
    for body in [
        "case-prefixes=['api::']",
        "doc=true\ncase-prefixes=['api::']",
        "lib=true\ncase-prefixes=[]",
        "lib=true\ncase-prefixes=['']",
        "lib=true\ncase-prefixes=['api']",
        "lib=true\ncase-prefixes=['api::::read::']",
        "lib=true\ncase-prefixes=['api::*::']",
        "lib=true\ncase-prefixes=['api::','api::']",
        "lib=true\ncase-prefixes=['api::read::','api::']",
    ] {
        let faults = errors(&[("fastgate.toml", &format!("{base}{body}\n"))]);
        assert!(
            places(&faults)
                .iter()
                .any(|(_, _, _, key)| key == "target.t.case-prefixes"),
            "{body}: {faults:?}"
        );
    }
}

#[test]
fn rust_targets_take_shared_cargo_selectors_and_reject_foreign_keys() {
    let c = sample();
    let RunKind::Rust(rust) = &c.runs["cargo"].kind else {
        panic!("expected a built-in Rust target");
    };
    assert_eq!(rust.build.manifest, "Cargo.toml");
    assert!(rust.parallel);
    assert_eq!(rust.build.profile.as_deref(), Some("verification-native"));
    assert_eq!(
        rust.build.targets,
        fastgate_workspace::config::RustTargets {
            lib: true,
            bins: true,
            tests: true,
            named: vec!["integration".into()],
        }
    );

    for (runner, keys, key) in [
        ("rust", "doc = true\nlib = true", "doc"),
        ("rust", "doc = true\ncase-wrap = ['true']", "case-wrap"),
        ("rust", "parallel = 0", "parallel"),
        ("command", "command = ['true']\nbins = false", "bins"),
    ] {
        let config = format!(
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = '{runner}'\n{keys}\n"
        );
        let diags = errors(&[("fastgate.toml", &config)]);
        assert!(
            places(&diags)
                .iter()
                .any(|(_, _, _, loc)| loc == &format!("target.t.{key}")),
            "{config}: {diags:?}"
        );
    }
    let dir = project(&[(
        "fastgate.toml",
        "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'rust'\ndoc = true\nfilter = 'ordinary'\n",
    )]);
    let loaded = load(Find::Upward(dir.path().into())).expect("docs target loads");
    let RunKind::Rust(docs) = &loaded.config.runs["t"].kind else {
        panic!("expected a built-in Rust target");
    };
    assert!(docs.doc_only);
    assert_eq!(docs.filter.as_deref(), Some("ordinary"));
}

#[test]
fn retired_rust_engines_get_normal_config_diagnostics() {
    let config = "[test]\nrust-runner = 'cargo-test'\n";
    let lane =
        "paths = ['**']\n[target.rust]\nrunner = 'nextest'\n[target.leaf]\nrunner = 'cargo-test'\n";
    let diagnostics = errors(&[("fastgate.toml", config), (LANE, lane)]);
    let at = places(&diagnostics);
    assert!(at.iter().any(|(code, _, line, key)| {
        *code == fastgate_diag::codes::config::UNKNOWN_KEY.id
            && *line == 2
            && key == "test.rust-runner"
    }));
    for (line, key, runner) in [
        (3, "target.rust.runner", "nextest"),
        (5, "target.leaf.runner", "cargo-test"),
    ] {
        let diagnostic = diagnostics
            .iter()
            .find(|d| {
                d.location.as_ref().is_some_and(|at| {
                    at.file == Path::new(LANE)
                        && at.line == Some(line)
                        && at.key.as_deref() == Some(key)
                })
            })
            .unwrap_or_else(|| panic!("missing diagnostic at {key}: {diagnostics:?}"));
        assert_eq!(
            diagnostic.code.id,
            fastgate_diag::codes::config::BAD_VALUE.id
        );
        assert!(diagnostic.cause.contains(runner), "{diagnostic:?}");
        assert!(diagnostic.cause.contains("use one of"), "{diagnostic:?}");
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
            "[boundary.lane]\npaths=['**']\n[target.self]\nboundary='lane'\nrunner = 'parts'\nparts = {parts}\n\
             [target.leaf]\nboundary='lane'\nrunner = 'command'\ncommand = ['true']\nselection = '{leaf_selection}'\n"
        );
        let ds = errors(&[("fastgate.toml", &config)]);
        assert!(ds.iter().any(|d| d.cause.contains(why)), "{ds:?}");
    }
}

#[test]
fn explicit_rules_come_in_file_order_then_one_rule_per_boundary() {
    let m = sample().model;
    assert!(m.fastignore.skips(Path::new("sub/example.snap"), false));
    let origins: Vec<_> = m.rules.iter().map(|r| r.origin.clone()).collect();
    // The sample's `[boundaries]` leaves docs out, and `web` takes them back in.
    let boundary = |name: &str| RuleOrigin::Boundary {
        name: name.into(),
        ignore: vec![],
        include: vec![],
        docs: if name == "web" {
            fastgate_workspace::config::keys::boundaries::Docs::Include
        } else {
            fastgate_workspace::config::keys::boundaries::Docs::Exclude
        },
    };
    let explicit = RuleOrigin::Explicit;
    assert_eq!(
        origins,
        [
            explicit.clone(),
            explicit.clone(),
            explicit.clone(),
            explicit,
            boundary("api"),
            boundary("protocol"),
            boundary("web"),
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
        m.rules[4].paths[0].source.key.as_deref(),
        Some("boundary.api.paths[0]")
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
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n",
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
    let text = r#"[test]
budget = "30"
[general]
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
"#;
    let lane = r#"paths = ["**"]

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
    let read = errors(&[("fastgate.toml", text), (LANE, lane)]);
    assert_eq!(
        places(&read),
        [
            ("FG2013", "fastgate.toml".into(), 4, "general.tier".into()),
            ("FG2014", "fastgate.toml".into(), 2, "test.budget".into()),
            ("FG2011", LANE.into(), 5, "target.t.reaches".into()),
            ("FG2010", LANE.into(), 9, "target.u.ownz".into()),
            ("FG2015", "fastgate.toml".into(), 6, "rule[0]".into()),
            ("FG2015", "fastgate.toml".into(), 9, "rule[1]".into()),
            ("FG2013", "fastgate.toml".into(), 14, "rule[2]".into()),
            ("FG2016", "fastgate.toml".into(), 18, "group.g".into()),
            ("FG2020", LANE.into(), 11, "target.\"@bad\"".into()),
            ("FG2012", LANE.into(), 7, "target.u.command".into()),
        ]
    );
    // Fixed, target `t` reads cleanly, and its missing command shows.
    let text = text.replace("tier = \"warm\"", "tier = \"fast\"");
    let lane = lane
        .replace("reaches = \"u\"", "reaches = [\"u\"]")
        .replace("ownz", "reads");
    let resolved = errors(&[("fastgate.toml", &text), (LANE, &lane)]);
    assert_eq!(
        places(&resolved),
        [
            ("FG2014", "fastgate.toml".into(), 2, "test.budget".into()),
            ("FG2015", "fastgate.toml".into(), 6, "rule[0]".into()),
            ("FG2015", "fastgate.toml".into(), 9, "rule[1]".into()),
            ("FG2013", "fastgate.toml".into(), 14, "rule[2]".into()),
            ("FG2016", "fastgate.toml".into(), 18, "group.g".into()),
            ("FG2020", LANE.into(), 11, "target.\"@bad\"".into()),
            ("FG2012", LANE.into(), 3, "target.t.command".into()),
            ("FG2012", LANE.into(), 7, "target.u.command".into()),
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

#[cfg(feature = "schema")]
#[test]
fn every_explain_hint_names_a_key_explain_knows() {
    let text =
        "[defaults]\ntier = \"warm\"\nbudgte = \"5s\"\n[[rule]]\npaths = \"a\"\nowner = \"t\"\n";
    let lane = "paths = ['**']\n[target.t]\nrunner = \"command\"\nreaches = 1\n[target.\"web.app\"]\nrunner = \"command\"\nownz = []\n";
    let diags = errors(&[("fastgate.toml", text), (LANE, lane)]);
    let hints: Vec<&str> = diags
        .iter()
        .filter_map(|d| d.next.as_deref()?.strip_prefix("fastgate config explain "))
        .collect();
    assert!(hints.len() >= 4, "{diags:#?}");
    for key in hints {
        fastgate_workspace::config::explain::explain(key)
            .unwrap_or_else(|e| panic!("{key}: {}", e.cause));
    }
}

#[test]
fn whole_unit_tool_options_are_refused_with_the_unit_and_source() {
    let errors = errors(&[(
        "fastgate.toml",
        "[boundary.lane]\npaths=['**']\n[target.python-types]\nboundary='lane'\nrung = \"typecheck\"\nrunner = \"mypy\"\nversion = \"2.4.1\"\nreads = [\"**/*.py\"]\nargs = [\"--strict\"]\n",
    )]);
    let fault = errors
        .iter()
        .find(|d| d.code.id == "FG9008")
        .expect("unit fault");
    assert!(fault.cause.contains("python-types"));
    assert!(fault.cause.contains("takes no args"));
    let location = fault.location.as_ref().expect("source");
    assert_eq!(location.line, Some(8));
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
        "[boundary.lane]\npaths=['**']\n[target.web-types]\nboundary='lane'\nrung = \"typecheck\"\nrunner = \"tsc\"\nroot = \"web\"\nproject-file = \"ts/strict.json\"\nversion = \"7.0.2\"\nreads = [\"**/*.ts\"]\n",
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
            "[boundary.lane]\npaths=['**']\n[target.web-lint]\nboundary='lane'\nrung = \"lint\"\nrunner = \"oxlint\"\npaths = [\"src/**\"]\nreads = [\"src/**\"]\nversion = \"1.95.0\"\nargs = [\"{arg}\"]\n"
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

/// Every key only some runners read, set on one target of each runner.
#[test]
fn a_key_the_runner_does_not_read_is_refused_in_a_fixed_order() {
    let every = "command = ['x']\nper-file = { files = ['x'], command = ['x', '{file}'] }\njunit = true\nmanifest = 'x'\npackages = ['x']\ntrimpath = true\nfeatures = ['x']\nfilter = 'x'\ncase-prefixes = ['api::']\nrun-ignored = 'all'\ndata-readers = { 'x' = ['x'] }\ntarget-dir = 'x'\nwrap = ['x']\ncase-wrap = ['x']\ndatabase = 'x'\nworker-urls-env = 'APP_URLS'\nenv = { X = 'x' }\nbudget = '1s'\ntimeout = '1m'\nneeds = ['x']\nparts = ['x']\nparallel = true\nlib = true\nbins = true\ntests = true\ntest = ['x']\ndoc = true\nprofile = 'x'\ncwd = 'x'\nroot = 'x'\npaths = ['x']\nlauncher = ['x']\nexecutable = 'x'\nversion = '1.0.0'\nproject-file = 'x'\nargs = ['x']\n";
    let tool = "command per-file junit manifest packages trimpath features filter case-prefixes run-ignored data-readers target-dir wrap case-wrap database worker-urls-env env budget needs parts parallel lib bins tests test doc profile";
    let tools = [
        "ruff", "oxlint", "oxfmt", "mypy", "ty", "tsc", "clippy", "rustfmt",
    ];
    let tests = [
        (
            "command",
            "manifest packages features filter case-prefixes run-ignored data-readers target-dir root paths launcher executable version project-file args parts trimpath lib bins tests test doc case-wrap worker-urls-env profile",
        ),
        (
            "rust",
            "command junit root paths launcher executable version project-file args parts per-file trimpath worker-urls-env",
        ),
        (
            "go",
            "command junit manifest features filter case-prefixes run-ignored data-readers target-dir root paths launcher executable version project-file args parts per-file lib bins tests test doc case-wrap database worker-urls-env profile",
        ),
        (
            "parts",
            "command junit manifest packages features filter case-prefixes run-ignored data-readers target-dir wrap cwd env budget timeout parallel root paths launcher executable version project-file args per-file trimpath lib bins tests test doc case-wrap database worker-urls-env profile",
        ),
    ];
    for (runner, refused) in tests.into_iter().chain(tools.map(|name| (name, tool))) {
        let text = format!(
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = '{runner}'\n{every}"
        );
        let s = Setup::new(&[("fastgate.toml", &text)], &[]);
        let faults = s.load(&[], &[]).expect_err(runner);
        let fix = if refused == tool {
            ""
        } else {
            "; remove it or change the runner"
        };
        let why = |key| format!("`target.t`: `{key}` is not read by `runner = \"{runner}\"`{fix}");
        let found: Vec<_> = faults
            .iter()
            .filter(|fault| fault.cause.contains("is not read by"))
            .map(|fault| fault.cause.clone())
            .collect();
        assert_eq!(found, refused.split(' ').map(why).collect::<Vec<_>>());
    }
}

#[test]
fn a_data_reader_is_a_package_or_one_test_of_it() {
    let load = |entry: &str| {
        let text = format!(
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'rust'\n[target.t.data-readers]\n{entry}\n"
        );
        Setup::new(&[("fastgate.toml", &text)], &[]).load(&[], &[])
    };
    for entry in [
        "",
        "'a/data/**' = ['api']",
        "'a/data/**' = ['api', 'web --test fixtures']",
    ] {
        assert!(load(entry).is_ok(), "{entry}");
    }
    for (entry, says) in [
        ("'a/**' = []", "names at least one reader"),
        ("'a/**' = ['']", "is no reader"),
        ("'a/**' = ['--workspace']", "is no reader"),
        ("'a/**' = ['api --test']", "is no reader"),
        ("'a/**' = ['api --lib x']", "is no reader"),
        ("'a/**' = ['api --test a b']", "is no reader"),
        ("'a/[' = ['api']", "a/["),
    ] {
        let faults = load(entry).expect_err(entry);
        let [fault] = &faults[..] else {
            panic!("{entry}: {faults:#?}")
        };
        assert!(fault.cause.contains(says), "{entry}: {}", fault.cause);
        assert_eq!(fault.location.as_ref().unwrap().line, Some(6), "{entry}");
    }
}

#[test]
fn a_database_a_target_cannot_use_is_refused_at_its_line() {
    let table = "[database.d]\nimage = 'postgres:18'\nschemas = ['s']\ninputs = ['m.sql']\nbuild-template = ['true']\n";
    let faults = |name: &str, keys: &str| {
        let target = format!(
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'rust'\npackages = ['a']\ndatabase = '{name}'\n"
        );
        let text = format!("{target}{keys}\n{table}");
        let loaded = Setup::new(&[("fastgate.toml", &text)], &[]).load(&[], &[]);
        loaded.err().unwrap_or_default()
    };
    for keys in [
        "",
        "wrap = ['nice', 'db', 'copy-tool']",
        "run-ignored = 'only'",
    ] {
        assert_eq!(faults("d", keys).len(), 0, "{keys}");
    }
    for (name, keys, says) in [
        ("e", "", "names no `[database.<name>]`"),
        ("d", "case-wrap = ['nice']", "remove `case-wrap`"),
        (
            "d",
            "wrap = ['fastgate', 'db', 'session', 'd', '--']",
            "`wrap`",
        ),
        (
            "d",
            "wrap = ['sh', '-c', 'fastgate db session d -- \"$@\"', 'sh']",
            "`wrap`",
        ),
        ("d", "wrap = ['fastgate', 'wrap-db']", "`wrap`"),
        ("d", "doc = true", "`doc` runs none"),
    ] {
        let faults = faults(name, keys);
        let [fault] = &faults[..] else {
            panic!("{keys}: {faults:#?}")
        };
        assert!(fault.cause.contains(says), "{keys}: {}", fault.cause);
        assert_eq!(fault.location.as_ref().unwrap().line, Some(6), "{keys}");
    }
}

/// A command, whole or one launch per file, takes a fresh copy of its database for each launch,
/// so a command that opens a session of its own would hand its tests a second database.
#[test]
fn a_command_target_takes_a_database_and_refuses_a_session_of_its_own() {
    let table = "[database.d]\nimage = 'postgres:18'\nschemas = ['s']\ninputs = ['m.sql']\nbuild-template = ['true']\n";
    let faults = |keys: &str| {
        let target = format!(
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'command'\ndatabase = 'd'\n{keys}\n"
        );
        let loaded = Setup::new(&[("fastgate.toml", &format!("{target}{table}"))], &[]);
        let loaded = loaded.load(&[], &[]);
        if let Ok(loaded) = &loaded {
            assert_eq!(
                loaded.config.runs["t"].database.as_deref(),
                Some("d"),
                "{keys}"
            );
        }
        loaded.err().unwrap_or_default()
    };
    for keys in [
        "command = ['make', 'test']",
        "command = ['run', '{junit}']\njunit = true",
        "per-file = { files = ['t/*.sh'], command = ['sh', '{file}'] }",
        // The same words as a suite's own filters start no session.
        "command = ['suite', '--group', 'db', '--topic', 'session']",
        "command = ['sh', '-c', 'run-tests wrap-db-report']",
        // A literal argument that holds the words is one word, not a launch.
        "command = ['suite', '--title', 'fastgate db session']",
    ] {
        assert_eq!(faults(keys).len(), 0, "{keys}");
    }
    for keys in [
        "command = ['fastgate', 'db', 'session', 'd', '--', 'make']",
        "command = ['sh', '-c', 'exec /usr/local/bin/fastgate wrap-db -- make']",
        "per-file = { files = ['t/*.sh'], command = ['fastgate', 'wrap-db', 'sh', '{file}'] }",
    ] {
        let faults = faults(keys);
        let [fault] = &faults[..] else {
            panic!("{keys}: {faults:#?}")
        };
        assert_eq!(
            fault.code.id,
            fastgate_diag::codes::config::BAD_VALUE.id,
            "{keys}"
        );
        assert!(
            fault.cause.contains("opens the target's session"),
            "{keys}: {}",
            fault.cause
        );
    }
}

#[test]
fn the_config_and_compiled_rules_share_the_loaded_model() {
    let loaded = Setup::new(&[("fastgate.toml", TARGET_ONLY)], &[])
        .load(&[], &[])
        .expect("valid target");
    assert!(std::ptr::eq(
        loaded.config.model.as_ref(),
        loaded.compiled.model()
    ));
}

#[test]
fn native_database_pytest_controller_gets_one_exclusive_database_server_per_worker() {
    let template = r#"
[boundary.lane]
paths = ["**"]
[target.api]
boundary = "lane"
runner = "pytest"
split = false
parallel = true
database = "local"
worker-urls-env = "TEST_WORKER_URLS"
cache-inputs = "never"
[database.local]
image = "postgres:18"
schemas = ["seed"]
inputs = ["m.sql"]
build-template = ["true"]
"#;
    let load = |text: &str| Setup::new(&[("fastgate.toml", text)], &[]).load(&[], &[]);
    load(&template.replace("cache-inputs = \"never\"", ""))
        .expect("automatic inputs for isolated workers");
    load(template).expect("single controller and private worker databases");
    // The database's state keys the pass, so the target may name its own inputs.
    load(&template.replace("cache-inputs = \"never\"", "cache-inputs = 'declared'"))
        .expect("declared inputs for isolated workers");
    load(&format!("{template}env.DATABASE_URL = '{{base-url}}'\n")).expect("base URL");
    for (from, to) in [
        ("split = false", "split = true"),
        ("database = \"local\"", ""),
        ("worker-urls-env = \"TEST_WORKER_URLS\"", ""),
        ("TEST_WORKER_URLS", "PATH"),
        ("TEST_WORKER_URLS", "PYTEST_ADDOPTS"),
        ("TEST_WORKER_URLS", "LD_PRELOAD"),
        ("TEST_WORKER_URLS", "PGPASSWORD"),
        ("TEST_WORKER_URLS", "DATABASE_URL"),
        ("TEST_WORKER_URLS", "FASTGATE_DB_URL"),
        ("TEST_WORKER_URLS", "2BAD"),
        ("parallel = true", "args = ['-n8']"),
        ("parallel = true", "args = ['--numprocesses=4']"),
        (
            "parallel = true",
            "parallel = true\nenv.TEST_WORKER_URLS='bad'",
        ),
        ("[database.local]", "[database.wrong]"),
        ("[database.local]", "[database.local]\nshards = 2"),
    ] {
        assert!(
            load(&template.replace(from, to)).is_err(),
            "accepted {to} in place of {from}"
        );
    }
    reject_worker_overrides(template);
}

fn reject_worker_overrides(template: &str) {
    let load = |text: &str| Setup::new(&[("fastgate.toml", text)], &[]).load(&[], &[]);
    for (from, to) in [
        ("parallel = true", "args = ['-n', '4']"),
        ("parallel = true", "args = ['--tx', 'popen']"),
        ("parallel = true", "wrap = ['fastgate','wrap-db']"),
        (
            "[database.local]",
            "[database.local]\nbefore-rename = {command=['true']}",
        ),
        (
            "[database.local]",
            "[database.local]\nafter-copy = {command=['true']}",
        ),
        (
            "[database.local]",
            "[database.local]\nbefore-drop = {command=['true']}",
        ),
        (
            "[database.local]",
            "[database.local]\nenv.test_worker_urls = 'bad'",
        ),
        ("[database.local]", "[database.local]\nenv.PgHost = 'bad'"),
        (
            "[database.local]",
            "[database.local]\nenv.database_url = '{url}'",
        ),
        (
            "[database.local]",
            "[database.local]\nenv.DATABASE_URL = '{url}'",
        ),
    ] {
        assert!(
            load(&template.replace(from, to)).is_err(),
            "accepted {to} in place of {from}"
        );
    }
}

/// Every new PostgreSQL database already has `public` and `information_schema`, and PostgreSQL
/// reserves each name that starts with `pg_`, so a template that lists one could never be built.
#[test]
fn a_schema_postgresql_already_has_or_reserves_is_refused_at_load() {
    let faults = |schemas: &str| {
        let text = format!(
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = 'command'\ncommand = ['true']\ndatabase = 'd'\n\
             [database.d]\nimage = 'postgres:18'\nschemas = {schemas}\ninputs = ['m.sql']\nbuild-template = ['true']\n"
        );
        let loaded = Setup::new(&[("fastgate.toml", &text)], &[]).load(&[], &[]);
        loaded.err().unwrap_or_default()
    };
    let plain = faults("['app', 'public_api', 'apg_x']");
    assert!(plain.is_empty(), "{plain:#?}");
    for name in ["public", "information_schema", "pg_app"] {
        let faults = faults(&format!("['app', '{name}']"));
        let [fault] = &faults[..] else {
            panic!("{name}: {faults:#?}")
        };
        assert_eq!(fault.code.id, "FG2013", "{name}");
        let key = fault.location.as_ref().and_then(|l| l.key.as_deref());
        assert_eq!(key, Some("database.d.schemas"), "{name}");
        for says in [name, "already has or reserves", "such as `app`"] {
            assert!(fault.cause.contains(says), "{name}: {}", fault.cause);
        }
    }
}
