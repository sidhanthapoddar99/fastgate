//! Round-2 tests for empty old tables, duration/size equivalence in global collisions,
//! global `[rust.test]` / `[cache]` env settings and `explain_target` runner/pass-key parity.

use crate::config::common::*;
use fastgate_workspace::config::project::OneTarget;
use fastgate_workspace::config::view::explain_target::explain_target;

#[test]
fn empty_old_tables_load_with_fg2033_in_every_layer() {
    let empty_tables = "[defaults]\n# tier = \"fast\"\n[project]\n# id = \"x\"\n[rust.test-profile]\n# debug = 0\n";
    let empty_global = format!("{empty_tables}[builds]\n# ram-budget = \"4GiB\"\n");
    let main = format!("[general]\ninclude = [\"part.toml\"]\n{empty_tables}{TARGET}");
    let s = Setup::new(
        &[
            ("fastgate.toml", &main),
            ("part.toml", empty_tables),
            ("fastgate.local.toml", empty_tables),
            (
                "fastgate.extra.json",
                r#"{"defaults": {}, "project": {}, "rust": {"test-profile": {}}}"#,
            ),
        ],
        &[("fastgate.toml", &empty_global)],
    );
    let l = s
        .load(&[], &[])
        .expect("empty old tables load in every layer");
    let fg2033: Vec<_> = l
        .warnings
        .iter()
        .filter(|w| w.code.id == "FG2033")
        .collect();
    // 3 in project + 3 in include + 3 in local + 3 in extra + 4 in global = 16 warnings.
    assert_eq!(fg2033.len(), 16, "{fg2033:#?}");
}

#[test]
fn equivalent_durations_and_sizes_in_global_do_not_collide_while_unequal_do() {
    let eq_global = "[defaults]\nbudget = \"1m\"\n[test]\nbudget = \"60s\"\n\
                     [builds]\nram-budget = \"1GiB\"\n[ram]\nbudget = \"1024MiB\"\n";
    let s = Setup::new(
        &[("fastgate.toml", TARGET)],
        &[("fastgate.toml", eq_global)],
    );
    let g = fastgate_workspace::config::load_global(s.home.path())
        .expect("1m == 60s and 1GiB == 1024MiB");
    assert_eq!(g.global.test.budget.value, "60s");
    assert!(s.load(&[], &[]).is_ok());

    let neq_global = "[defaults]\nbudget = \"1m\"\n[test]\nbudget = \"61s\"\n";
    std::fs::write(s.home.path().join("fastgate.toml"), neq_global).expect("write");
    let err = fastgate_workspace::config::load_global(s.home.path()).expect_err("1m != 61s");
    assert_eq!(err[0].code.id, "FG2034", "{err:?}");
}

#[test]
fn global_rust_build_and_cache_env_settings_take_effect() {
    let global = "[rust.test]\nbuild-once = false\none-target = \"group\"\n\
                  [cache]\nenv-mode = \"strict\"\nstrip-session-env = [\"GLOBAL_SID\"]\npass-env = [\"GLOBAL_KEEP\"]\n";
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[("fastgate.toml", global)]);
    let l = s.load(&[], &[]).expect("global settings load");
    assert!(!l.config.rust.build_once);
    assert_eq!(l.config.rust.one_target, OneTarget::Group);
    assert!(l.config.strict_env);
    assert_eq!(l.config.strip_session_env, ["GLOBAL_SID"]);
    assert_eq!(l.config.pass_env, ["GLOBAL_KEEP"]);

    // Legacy [rust] build-once and one-target in global also take effect.
    let legacy_global = "[rust]\nbuild-once = false\none-target = \"group\"\n";
    std::fs::write(s.home.path().join("fastgate.toml"), legacy_global).expect("write");
    let l2 = s.load(&[], &[]).expect("legacy global rust loads");
    assert!(!l2.config.rust.build_once);
    assert_eq!(l2.config.rust.one_target, OneTarget::Group);
}

const MULTI_RUNNER_CFG: &str = "\
[test]
budget = \"9s\"
parallel = false

[boundary.lane]
paths=['**']
[target.plain]
boundary = 'lane'
runner = \"command\"
command = [\"true\"]
budget = \"100ms\"

[target.plain2]
boundary = 'lane'
runner = \"command\"
command = [\"true\"]
selection = \"opt-in\"
parallel = true

[target.junit-cmd]
boundary = 'lane'
runner = \"command\"
command = [\"true\"]
junit = true
budget = \"2s\"
parallel = true
timeout = \"10m\"

[target.go-api]
boundary = 'lane'
runner = \"go\"

[target.parts]
boundary = 'lane'
runner = \"parts\"
parts = [\"plain2\"]

[target.lintr]
boundary = 'lane'
runner = \"ruff\"
version = \"0.14.0\"
rung = \"lint\"
selection = \"opt-in\"
paths = [\".\"]
";

#[test]
fn explain_target_command_and_go_rules() {
    let s = Setup::new(&[("fastgate.toml", MULTI_RUNNER_CFG)], &[]);
    let l = s.load(&[], &[]).expect("loads");

    let pb = explain_target(&l, "plain", "budget").expect("plain budget");
    assert!(pb.applies);
    assert_eq!(pb.value, Some(serde_json::json!("100ms")));
    assert!(pb.in_pass_key, "a command without junit stores a pass");
    assert!(
        explain_target(&l, "plain", "timeout")
            .expect("plain timeout")
            .in_pass_key
    );
    assert!(
        explain_target(&l, "plain", "target.plain.budget")
            .expect("target.plain.budget")
            .applies
    );
    assert!(
        !explain_target(&l, "plain", "test.budget")
            .expect("plain test.budget")
            .applies
    );

    let pt = explain_target(&l, "plain2", "parallel").expect("plain2 parallel");
    assert!(pt.applies);
    assert_eq!(pt.value, Some(serde_json::json!(true)));
    assert!(pt.in_pass_key);
    assert!(
        !explain_target(&l, "plain2", "test.parallel")
            .expect("plain2 test.parallel")
            .applies
    );
}

#[test]
fn explain_target_names_the_settings_a_stored_pass_is_keyed_on() {
    let s = Setup::new(&[("fastgate.toml", MULTI_RUNNER_CFG)], &[]);
    let l = s.load(&[], &[]).expect("loads");

    for key in ["budget", "test.budget", "parallel", "timeout"] {
        let j = explain_target(&l, "junit-cmd", key).expect(key);
        assert!(j.applies, "junit-cmd {key}");
        assert!(j.in_pass_key, "command with junit stores a pass for {key}");
    }

    for key in [
        "budget",
        "test.budget",
        "go.test.budget",
        "parallel",
        "test.parallel",
        "go.parallel",
        "go.test.parallel",
        "timeout",
    ] {
        let g = explain_target(&l, "go-api", key).expect(key);
        assert!(g.applies, "{key}");
        assert!(g.in_pass_key, "a Go target stores a pass for {key}");
    }
}

#[test]
fn explain_target_parts_and_lint_rules() {
    let s = Setup::new(&[("fastgate.toml", MULTI_RUNNER_CFG)], &[]);
    let l = s.load(&[], &[]).expect("loads");

    for key in ["timeout", "parallel", "budget", "test.budget"] {
        assert!(
            !explain_target(&l, "parts", key).expect(key).applies,
            "parts {key}"
        );
    }
    assert!(
        explain_target(&l, "parts", "tier")
            .expect("parts tier")
            .applies
    );
    assert!(
        explain_target(&l, "parts", "test.fail-fast")
            .expect("parts fail-fast")
            .applies
    );

    let lt = explain_target(&l, "lintr", "timeout").expect("lintr timeout");
    assert!(lt.applies);
    assert!(!lt.in_pass_key);
    for key in ["test.fail-fast", "budget", "parallel"] {
        assert!(
            !explain_target(&l, "lintr", key).expect(key).applies,
            "lintr {key}"
        );
    }
}

#[test]
fn the_old_cleanup_switch_reads_as_its_days_with_a_warning_and_a_disagreeing_pair_is_refused() {
    let global = |text: &str| {
        let s = Setup::new(&[("fastgate.toml", "")], &[("fastgate.toml", text)]);
        fastgate_workspace::config::load_global(s.home.path())
    };
    let off = global("[retention]\nclean-old-builds = false\n").expect("loads");
    assert_eq!(
        off.global.retention.old_builds_after_days, 0,
        "false is off"
    );
    let warned: Vec<&str> = off.warnings.iter().map(|w| w.cause.as_str()).collect();
    assert_eq!(off.warnings[0].code.id, "FG2033", "{warned:?}");
    assert!(warned[0].contains("is now `retention.old-builds-after-days`"));
    let on = global("[retention]\nclean-old-builds = true\n").expect("loads");
    assert_eq!(
        on.global.retention.old_builds_after_days, 2,
        "true is the default"
    );
    let both = "[retention]\nclean-old-builds = false\nold-builds-after-days = 0\n";
    assert!(global(both).is_ok(), "a pair that agrees loads");
    let disagree = "[retention]\nclean-old-builds = false\nold-builds-after-days = 3\n";
    let err = global(disagree).expect_err("a pair that disagrees");
    assert_eq!(err[0].code.id, "FG2034", "{err:?}");
}

#[test]
fn an_old_key_in_a_file_that_never_took_it_is_told_its_name_of_today() {
    for (text, says) in [
        (
            "[cache]\nmax-pass-bytes = 5\n",
            "`cache.max-pass-bytes` is now `retention.max-pass-bytes`",
        ),
        ("[builds]\nram-budget = 5\n", "`builds` is now `ram`"),
    ] {
        let s = Setup::new(&[("fastgate.toml", text)], &[]);
        let faults = s.load(&[], &[]).expect_err(text);
        assert_eq!(faults[0].code.id, "FG2010", "{faults:?}");
        let notes = &faults[0].notes;
        assert!(notes.iter().any(|note| note == says), "{notes:?}");
    }
}
