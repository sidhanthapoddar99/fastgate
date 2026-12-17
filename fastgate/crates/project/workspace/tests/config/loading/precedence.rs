//! Which layer wins: the global config, the project files, variables and flags, and that an
//! override never hides a bad value below it.

use crate::config::common::*;
use fastgate_workspace::config::LayerKind;
use fastgate_workspace::select::Tier;

#[test]
fn each_layer_wins_over_the_one_below() {
    let project = format!("[defaults]\nbudget = \"2s\"\n{TARGET}");
    let s = Setup::new(
        &[
            ("fastgate.toml", &project),
            ("fastgate.local.toml", "[defaults]\nbudget = \"4s\"\n"),
            (
                "fastgate.extra.json",
                "{\"defaults\": {\"budget\": \"3s\"}}",
            ),
        ],
        &[("fastgate.toml", "[defaults]\nbudget = \"1s\"\n")],
    );
    let env = [("FASTGATE_BUDGET", "5s")];
    assert_budget(&s, &env, &[("defaults.budget", "6s")], 6, "flag --budget");
    assert_budget(&s, &env, &[], 5, "env FASTGATE_BUDGET");
    assert_budget(&s, &[], &[], 4, "fastgate.local.toml:2:10");
    std::fs::remove_file(s.project.path().join("fastgate.local.toml")).expect("rm");
    assert_budget(&s, &[], &[], 3, "fastgate.extra.json:1:25");
    std::fs::remove_file(s.project.path().join("fastgate.extra.json")).expect("rm");
    assert_budget(&s, &[], &[], 2, "fastgate.toml:2:10");
    fastgate_workspace::config::migrate::write_test_project(
        s.project.path().join("fastgate.toml"),
        TARGET,
    )
    .expect("write");
    assert_budget(&s, &[], &[], 1, "fastgate.toml:2:10");
    std::fs::remove_file(s.home.path().join("fastgate.toml")).expect("rm");
    assert_budget(&s, &[], &[], 30, "built-in default");
    let kinds: Vec<_> = s
        .load(&[], &[])
        .expect("loads")
        .layers
        .into_iter()
        .map(|l| l.kind)
        .collect();
    assert_eq!(kinds, [LayerKind::Project, LayerKind::Include]);
}

#[test]
fn a_global_value_no_layer_overrides_stands_with_its_source() {
    let s = Setup::new(
        &[("fastgate.toml", TARGET)],
        &[("fastgate.toml", "[defaults]\ntier = \"heavy\"\n")],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(l.config.tier, Tier::Heavy);
    let tier = l.tree.at(&["general", "tier"]).expect("tier");
    assert!(
        tier.source.to_string().ends_with("fastgate.toml:2:8"),
        "{}",
        tier.source
    );
}

#[test]
fn pass_room_follows_the_project_and_local_layers_with_sources() {
    let machine =
        "[retention]\nmax-pass-bytes = 7\nmax-trace-bytes = 2\nclean-old-builds = false\n";
    let project = format!("[retention]\nmax-pass-bytes = 30\n{TARGET}");
    let local = "[retention]\nmax-pass-bytes = 0\n";
    let s = Setup::new(
        &[("fastgate.toml", &project), ("fastgate.local.toml", local)],
        &[("fastgate.toml", machine)],
    );
    let check = |bytes: u64, source: &str, lower: &[u64]| {
        let l = s.load(&[], &[]).expect("loads");
        let rows = fastgate_workspace::config::show::effective(&l);
        let row = rows
            .iter()
            .find(|r| r.key == "retention.max-pass-bytes")
            .expect("pass room");
        assert_eq!(row.value, bytes);
        let shadows: Vec<_> = row
            .overrides
            .iter()
            .map(|s| s.value.as_u64().unwrap())
            .collect();
        assert_eq!(shadows, lower);
        assert!(row.source.to_string().ends_with(source), "{}", row.source);
        assert!(l.tree.at(&["retention", "max-trace-bytes"]).is_none());
    };
    check(0, "fastgate.local.toml:2:18", &[30, 7]);
    std::fs::remove_file(s.project.path().join("fastgate.local.toml")).unwrap();
    check(30, "fastgate.toml:2:18", &[7]);
    fastgate_workspace::config::migrate::write_test_project(
        s.project.path().join("fastgate.toml"),
        TARGET,
    )
    .unwrap();
    check(7, "fastgate.toml:2:18", &[]);
    std::fs::remove_file(s.home.path().join("fastgate.toml")).unwrap();
    check(512 << 20, "built-in default", &[]);
}

#[test]
fn project_cache_exclusions_coexist_with_global_retention() {
    let project = format!("[cache]\ndefault-excludes = false\nexclude = [\".scratch\"]\n{TARGET}");
    let s = Setup::new(
        &[("fastgate.toml", &project)],
        &[("fastgate.toml", "[cache]\nmax-pass-bytes = 7\n")],
    );
    let loaded = s.load(&[], &[]).expect("both cache tables load");
    let cache = &loaded.project.cache;
    assert!(!cache.default_excludes.value);
    assert_eq!(cache.exclude[0].value, ".scratch");
    let rows = fastgate_workspace::config::show::effective(&loaded);
    let row = |key| rows.iter().find(|r| r.key == key).expect("row");
    assert_eq!(row("cache.default-excludes").value, false);
    let exclude = row("cache.exclude[0]");
    assert_eq!(exclude.value, ".scratch");
    assert_eq!(exclude.source.to_string(), "fastgate.toml:3:12");
    assert!(loaded.tree.at(&["cache", "max-pass-bytes"]).is_none());
    let global =
        fastgate_workspace::config::load_global(s.home.path()).expect("global cache loads");
    assert_eq!(global.global.retention.max_pass_bytes, 7);
}

#[test]
fn a_bad_value_from_a_variable_names_the_variable() {
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    let err = s
        .load(&[("FASTGATE_TIER", "warm")], &[])
        .expect_err("bad tier");
    assert_eq!(err[0].code.id, "FG2013");
    assert!(
        err[0].cause.contains("env FASTGATE_TIER"),
        "{}",
        err[0].cause
    );
    assert!(err[0].location.is_none());
}

#[test]
fn a_key_the_global_config_does_not_know_is_a_warning_and_a_project_key_an_error() {
    let global =
        "[future-section]\nenabled = true\n[reserve]\nnew-knob = 1\n[general]\nlater = true\n";
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[("fastgate.toml", global)]);
    let l = s.load(&[], &[]).expect("an older version still loads");
    let keys: Vec<&str> = l
        .warnings
        .iter()
        .filter(|w| w.code.id == "FG2010")
        .filter_map(|w| w.location.as_ref().and_then(|l| l.key.as_deref()))
        .collect();
    assert_eq!(
        keys,
        ["future-section", "general.later", "reserve.new-knob"]
    );
    assert!(
        l.warnings
            .iter()
            .all(|w| w.location.as_ref().is_some_and(|l| l.file.is_absolute()))
    );
    let global = fastgate_workspace::config::load_global(s.home.path()).expect("loads");
    assert_eq!(global.warnings.len(), 3, "{:?}", global.warnings);
    let project = format!("[cache]\nmax-pass-bytes = 30\n{TARGET}");
    fastgate_workspace::config::migrate::write_test_project(
        s.project.path().join("fastgate.toml"),
        project,
    )
    .expect("write");
    let err = s.load(&[], &[]).expect_err("a project file stays strict");
    assert_eq!(err[0].code.id, "FG2010");
}

#[test]
fn an_old_global_config_that_sets_a_dropped_key_warns_and_still_loads() {
    let global = "[reserve]\ncpu = \"2\"\nsweep-all-incremental = false\n\
                  [retention]\nkeep-days = 14\nmax-pass-bytes = 7\n[cache]\nkeep-days = 14\n";
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[("fastgate.toml", global)]);
    let l = s.load(&[], &[]).expect("an old global config still loads");
    let unknown: Vec<(String, String)> = l
        .warnings
        .iter()
        .filter(|w| w.code.id == "FG2010")
        .filter_map(|w| Some((w.location.as_ref()?.key.clone()?, w.cause.clone())))
        .collect();
    let dropped = [
        "cache.keep-days",
        "reserve.sweep-all-incremental",
        "retention.keep-days",
    ];
    assert_eq!(
        unknown,
        dropped.map(|key| (
            key.to_owned(),
            format!(
                "unknown key `{key}`; this version of fastgate ignores it, because the global \
                 config is shared with every version on the machine"
            )
        ))
    );
    let global = fastgate_workspace::config::load_global(s.home.path()).expect("loads");
    assert_eq!(global.warnings.len(), 3, "{:?}", global.warnings);
    assert_eq!(global.global.reserve.cpu.value, "2");
    assert_eq!(global.global.retention.max_pass_bytes, 7);
}

#[test]
fn a_quoted_key_the_global_config_does_not_know_is_left_out_whole() {
    let global = "[reserve]\n\"new.knob\" = 1\n\"odd key\" = { inner = 2 }\n";
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[("fastgate.toml", global)]);
    let l = s.load(&[], &[]).expect("an older version still loads");
    let keys: Vec<&str> = l
        .warnings
        .iter()
        .filter(|w| w.code.id == "FG2010")
        .filter_map(|w| w.location.as_ref().and_then(|l| l.key.as_deref()))
        .collect();
    assert_eq!(keys, ["reserve.\"new.knob\"", "reserve.\"odd key\""]);
}

#[cfg(unix)]
#[test]
fn a_global_config_that_cannot_be_looked_up_is_an_error() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let s = Setup::new(
        &[("fastgate.toml", TARGET)],
        &[("fastgate.toml", "[defaults]\n")],
    );
    let home = s.home.path();
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let blocked = std::fs::metadata(home.join("fastgate.toml")).is_err();
    let result = s.load(&[], &[]);
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o755)).expect("chmod back");
    if !blocked {
        return; // Running as root: permissions do not stop the lookup.
    }
    assert_eq!(result.expect_err("unreadable home")[0].code.id, "FG2002");
}

#[test]
fn an_override_does_not_hide_a_bad_value_below_it() {
    // A bad budget in the global config, and a bad tier in the project file, each under a good
    // override, still fail, each at its own file.
    let s = Setup::new(
        &[(
            "fastgate.toml",
            &format!("[defaults]\ntier = \"warm\"\n{TARGET}"),
        )],
        &[("fastgate.toml", "[defaults]\nbudget = \"soon\"\n")],
    );
    let err = s
        .load(&[("FASTGATE_BUDGET", "5s")], &[("defaults.tier", "heavy")])
        .expect_err("hidden faults");
    let got: Vec<_> = err
        .iter()
        .map(|d| {
            (
                d.code.id,
                d.location.as_ref().map(|l| l.file.display().to_string()),
            )
        })
        .collect();
    assert!(
        got.contains(&("FG2013", Some("fastgate.toml".into()))),
        "{got:?}"
    );
    assert!(
        got.iter()
            .any(|(c, f)| *c == "FG2014"
                && f.as_deref().is_some_and(|f| f.ends_with("fastgate.toml"))),
        "{got:?}"
    );
}

#[test]
fn a_bad_duration_from_a_variable_or_flag_names_it() {
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    let err = s
        .load(&[("FASTGATE_BUDGET", "soon")], &[])
        .expect_err("var");
    assert!(
        err[0].cause.contains("(from env FASTGATE_BUDGET)"),
        "{}",
        err[0].cause
    );
    let err = s.load(&[], &[("defaults.budget", "0s")]).expect_err("flag");
    assert!(
        err[0].cause.contains("(from flag --budget)"),
        "{}",
        err[0].cause
    );
}

// Only Unix can make a named pipe at a path in a folder.
#[cfg(unix)]
#[test]
fn a_local_config_fifo_is_refused_without_waiting_for_a_writer() {
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    let local = s.project.path().join("fastgate.local.toml");
    let created = std::process::Command::new("mkfifo")
        .arg("-m")
        .arg("600")
        .arg(&local)
        .status()
        .expect("mkfifo");
    assert!(created.success());
    let faults = s.load(&[], &[]).expect_err("a FIFO is not a config file");
    assert!(faults.iter().any(|fault| {
        fault.cause.contains("fastgate.local.toml")
            && fault.cause.contains("regular configuration file")
    }));
}

/// A config is read whole or not at all, so a file past the size cap is an error that names it,
/// never a config cut short.
#[test]
fn a_config_past_the_size_cap_is_an_error_that_names_it() {
    let project = format!("{TARGET}# {}\n", "x".repeat(8 << 20));
    let s = Setup::new(&[("fastgate.toml", &project)], &[]);
    let faults = s.load(&[], &[]).expect_err("too long to read whole");
    assert!(
        faults.iter().any(|fault| {
            fault.cause.contains("fastgate.toml") && fault.cause.contains("larger than 8 MiB")
        }),
        "{faults:?}"
    );
}
