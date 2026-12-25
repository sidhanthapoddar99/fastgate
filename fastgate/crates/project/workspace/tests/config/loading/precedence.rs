//! Which level wins: the home, the project's files, the ones of this checkout, variables and flags,
//! and that an override never hides a bad value below it. The first tests write the older form.

use crate::config::common::*;
use crate::config::form::{MAIN, Project, texts};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::show::set_values;
use fastgate_workspace::config::{LayerKind, load_global};
use std::time::Duration;

const API: (&str, &str) = (".fastgate/boundaries/api.yaml", "paths: ['**']\n");
const CHECKOUT: &str = ".fastgate/local/fastgate.yaml";
const HOME: &str = "fastgate.yaml";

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
fn project_cache_defaults_coexist_with_global_retention() {
    let project = format!("[cache]\ndefault-excludes = false\n{TARGET}");
    let s = Setup::new(
        &[("fastgate.toml", &project)],
        &[("fastgate.toml", "[cache]\nmax-pass-bytes = 7\n")],
    );
    let loaded = s.load(&[], &[]).expect("both cache tables load");
    let cache = &loaded.project.cache;
    assert!(!cache.default_excludes.value);
    let rows = fastgate_workspace::config::show::effective(&loaded);
    let row = |key| rows.iter().find(|r| r.key == key).expect("row");
    assert_eq!(row("cache.default-excludes").value, false);
    assert!(loaded.tree.at(&["cache", "max-pass-bytes"]).is_none());
    let global =
        fastgate_workspace::config::load_global(s.home.path()).expect("global cache loads");
    assert_eq!(global.global.retention.max_pass_bytes, 7);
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

/// Loads and checks the case limit in force and where it came from.
fn limit(project: &Project, env: &[(&str, &str)], flags: &[(&str, &str)], secs: u64, from: &str) {
    let loaded = project.with(env, flags);
    let loaded = loaded.unwrap_or_else(|faults| panic!("{}", texts(&faults).join("\n")));
    let budget = loaded.config.budget;
    assert_eq!(budget, Duration::from_secs(secs), "from {from}");
    let rows = set_values(&loaded);
    let row = rows.iter().find(|row| row.key == "checks.case-limit");
    let source = row.map_or_else(
        || "built-in default".to_owned(),
        |row| row.source.to_string(),
    );
    assert!(source.ends_with(from), "{source} is not {from}");
}

#[test]
fn each_level_wins_over_the_one_below() {
    let text = |secs: u8| format!("checks: {{ case-limit: {secs}s }}\n");
    let (home, main, local) = (text(1), text(2), text(3));
    let project = Project::new(&[API, (MAIN, &main), (CHECKOUT, &local)]).home(&[(HOME, &home)]);
    let env = [("FASTGATE_CASE_LIMIT", "4s")];
    let flags = [("checks.case-limit", "5s")];
    limit(&project, &env, &flags, 5, "flag --case-limit");
    limit(&project, &env, &[], 4, "env FASTGATE_CASE_LIMIT");
    limit(&project, &[], &[], 3, &format!("{CHECKOUT}:1:23"));
    std::fs::remove_file(project.root.path().join(CHECKOUT)).expect("rm");
    limit(&project, &[], &[], 2, &format!("{MAIN}:1:23"));
    std::fs::write(project.root.path().join(MAIN), "").expect("write");
    limit(&project, &[], &[], 1, "/fastgate.yaml:1:23");
    std::fs::remove_file(project.home.path().join(HOME)).expect("rm");
    limit(&project, &[], &[], 30, "built-in default");
    let layers = project.loaded().layers;
    let kinds: Vec<_> = layers.into_iter().map(|layer| layer.kind).collect();
    assert_eq!(kinds, [LayerKind::Project]);
}

/// The keys that the home has and this version does not know.
fn unknown(warnings: &[Diagnostic]) -> Vec<&str> {
    let unknown = warnings.iter().filter(|w| w.code.id == "FG2010");
    let mut keys: Vec<_> = unknown
        .filter_map(|w| w.location.as_ref()?.key.as_deref())
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn a_key_the_home_does_not_know_is_a_warning_and_in_a_project_a_fault() {
    let home = "future-section: { enabled: true }\nreserve: { cpu: 2, new-knob: 1 }\nlater: true\n";
    let project = Project::new(&[API]).home(&[(HOME, home)]);
    let loaded = project.loaded();
    let keys = ["future-section", "later", "reserve.new-knob"];
    assert_eq!(unknown(&loaded.warnings), keys);
    let why = "this version of fastgate ignores it, because the global config is shared with every \
               version on the machine";
    for warning in &loaded.warnings {
        assert!(warning.cause.ends_with(why), "{}", warning.cause);
        let place = warning.location.as_ref().expect("a place");
        assert!(place.file.is_absolute(), "{place:?}");
    }
    let machine = load_global(project.home.path()).expect("loads");
    assert_eq!(unknown(&machine.warnings), keys);
    assert_eq!(machine.global.reserve.cpu.value, "2");

    let faults = Project::new(&[API, (MAIN, "later: true\n")]).load();
    let faults = faults.expect_err("a project's file stays strict");
    assert_eq!((faults.len(), faults[0].code.id), (1, "FG2010"));
}

#[test]
fn a_quoted_key_the_home_does_not_know_is_left_out_whole() {
    let home = "reserve:\n  \"new.knob\": 1\n  \"odd key\": { inner: 2 }\n";
    let loaded = Project::new(&[API]).home(&[(HOME, home)]).loaded();
    let keys = ["reserve.\"new.knob\"", "reserve.\"odd key\""];
    assert_eq!(unknown(&loaded.warnings), keys);
}

#[cfg(unix)]
#[test]
fn a_home_that_cannot_be_looked_up_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new(&[API]).home(&[(HOME, "checks: {}\n")]);
    let home = project.home.path();
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let blocked = std::fs::metadata(home.join(HOME)).is_err();
    let result = project.load();
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o755)).expect("chmod back");
    if !blocked {
        return; // Running as root: permissions do not stop the lookup.
    }
    assert_eq!(result.expect_err("unreadable home")[0].code.id, "FG2002");
}

#[test]
fn an_override_does_not_hide_a_bad_value_below_it() {
    let files = [
        API,
        (MAIN, "checks: { fail-fast: 3 }\n"),
        (CHECKOUT, "checks: { fail-fast: true }\n"),
    ];
    let project = Project::new(&files).home(&[(HOME, "checks: { case-limit: soon }\n")]);
    let result = project.with(&[("FASTGATE_CASE_LIMIT", "5s")], &[]);
    let faults = texts(&result.map(|_| ()).expect_err("hidden faults"));
    let told = |file: &str, key: &str| {
        let place = format!("{file}:1: ");
        let mut faults = faults.iter();
        faults.any(|fault| fault.contains(&place) && fault.contains(key))
    };
    assert_eq!(faults.len(), 2, "{faults:?}");
    assert!(told(MAIN, "`checks.fail-fast`"), "{faults:?}");
    assert!(told("/fastgate.yaml", "`checks.case-limit`"), "{faults:?}");
}

#[test]
fn a_bad_duration_from_a_variable_or_flag_names_it() {
    let project = Project::new(&[API]);
    let env = [("FASTGATE_CASE_LIMIT", "soon")];
    let flag = [("checks.case-limit", "0s")];
    for (env, flags, from) in [
        (&env[..], &[][..], "(from env FASTGATE_CASE_LIMIT)"),
        (&[][..], &flag[..], "(from flag --case-limit)"),
    ] {
        let faults = project.with(env, flags).map(|_| ()).expect_err(from);
        assert!(faults[0].cause.contains(from), "{}", faults[0].cause);
        assert!(faults[0].location.is_none(), "{faults:?}");
    }
}

// Only Unix can make a named pipe at a path in a folder.
#[cfg(unix)]
#[test]
fn a_config_that_is_a_named_pipe_is_refused_without_waiting_for_a_writer() {
    let project = Project::new(&[API, (CHECKOUT, "")]);
    let local = project.root.path().join(CHECKOUT);
    std::fs::remove_file(&local).expect("rm");
    let created = std::process::Command::new("mkfifo")
        .args(["-m", "600"])
        .arg(&local)
        .status()
        .expect("mkfifo");
    assert!(created.success());
    let faults = project.faults();
    let says =
        |fault: &String| fault.contains(CHECKOUT) && fault.contains("regular configuration file");
    assert!(faults.iter().any(says), "{faults:?}");
}

/// A config is read whole or not at all, so a file past the size cap is an error that names it,
/// never a config cut short.
#[test]
fn a_config_past_the_size_cap_is_an_error_that_names_it() {
    let text = format!("# {}\n", "x".repeat(8 << 20));
    let faults = Project::new(&[API, (MAIN, &text)]).faults();
    let says = |fault: &String| fault.contains(MAIN) && fault.contains("larger than 8 MiB");
    assert!(faults.iter().any(says), "{faults:?}");
}
