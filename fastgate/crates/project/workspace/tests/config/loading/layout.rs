//! Layout, deprecation (`FG2033`), collisions (`FG2034`), `min-version` (`FG2035`, `FG2060`),
//! `[testing]` alias, and per-key file-role (`FG2018`) tests.

use crate::config::common::*;
use fastgate_workspace::config::{OLDEST_CONFIG, load};
use std::time::Duration;

const RUST_TARGET: &str = "[boundary.lane]\npaths=['**']\n[target.unit]\nboundary='lane'\nrunner = \"rust\"\npackages = [\"unit\"]\n";

#[test]
fn old_style_and_new_style_give_identical_effective_config_and_one_warning_per_old_key() {
    let old_project = format!(
        "[project]\nid = \"demo\"\ninclude = [\"part.toml\"]\nshow-insights = false\n\
         [defaults]\ntier = \"heavy\"\nbudget = \"12s\"\nfail_fast = false\n\
         [rust]\nbuild-once = false\none-target = \"group\"\n\
         [rust.test-profile]\nopt-level = 1\ndebug = \"limited\"\nincremental = false\n\
         {RUST_TARGET}budget = \"1m\"\n"
    );
    let new_project = format!(
        "[general]\nid = \"demo\"\ninclude = [\"part.toml\"]\nshow-insights = false\ntier = \"heavy\"\n\
         [test]\nbudget = \"12s\"\nfail-fast = false\n\
         [rust.test]\nbuild-once = false\none-target = \"group\"\n\
         [rust.test.profile]\nopt-level = 1\ndebug = \"limited\"\nincremental = false\n\
         {RUST_TARGET}budget = \"1m\"\n"
    );
    let old_global =
        "[builds]\nram-budget = \"4GiB\"\n[cache]\nmax-pass-bytes = 1000\nmax-trace-bytes = 2000\n";
    let new_global =
        "[ram]\nbudget = \"4GiB\"\n[retention]\nmax-pass-bytes = 1000\nmax-trace-bytes = 2000\n";

    let s = Setup::new(
        &[("fastgate.toml", &old_project), ("part.toml", "")],
        &[("fastgate.toml", old_global)],
    );
    let l_old = s.load(&[], &[]).expect("old loads");
    let g_old = fastgate_workspace::config::load_global(s.home.path()).expect("old global");

    fastgate_workspace::config::migrate::write_test_project(
        s.project.path().join("fastgate.toml"),
        &new_project,
    )
    .expect("write new project");
    std::fs::write(s.home.path().join("fastgate.toml"), new_global).expect("write new global");
    let l_new = s.load(&[], &[]).expect("new loads");
    let g_new = fastgate_workspace::config::load_global(s.home.path()).expect("new global");

    assert_eq!(l_old.config, l_new.config);

    let fg2033: Vec<&str> = l_old
        .warnings
        .iter()
        .filter(|w| w.code.id == "FG2033")
        .map(|w| w.cause.as_str())
        .collect();
    // 11 project renames + 3 global renames = 14 warnings, each naming its replacement.
    assert_eq!(fg2033.len(), 14, "{fg2033:#?}");
    assert!(fg2033.iter().all(|c| c.contains(" is now ")));
    assert!(
        l_new.warnings.iter().all(|w| w.code.id != "FG2033"),
        "{:?}",
        l_new.warnings
    );

    assert_eq!(
        g_old.global.ram.budget.as_ref().map(|b| &b.value),
        g_new.global.ram.budget.as_ref().map(|b| &b.value)
    );
    assert_eq!(
        g_old.global.retention.max_pass_bytes,
        g_new.global.retention.max_pass_bytes
    );
    assert_eq!(
        g_old.global.retention.max_trace_bytes,
        g_new.global.retention.max_trace_bytes
    );
}

#[test]
fn collisions_in_project_and_unequal_in_global_are_fg2034_while_equal_in_global_passes() {
    let dup = format!("[defaults]\nbudget = \"5s\"\n[test]\nbudget = \"5s\"\n{TARGET}");
    let s = Setup::new(&[("fastgate.toml", &dup)], &[]);
    let err = s.load(&[], &[]).expect_err("duplicate in project");
    assert_eq!(err[0].code.id, "FG2034", "{err:?}");
    assert!(err[0].cause.contains("defaults.budget"), "{}", err[0].cause);
    assert!(err[0].cause.contains("test.budget"), "{}", err[0].cause);

    let both_test = format!("[test]\nbudget = \"5s\"\n[testing]\nbudget = \"5s\"\n{TARGET}");
    let s_both = Setup::new(&[("fastgate.toml", &both_test)], &[]);
    let err = s_both.load(&[], &[]).expect_err("test + testing");
    assert_eq!(err[0].code.id, "FG2034", "{err:?}");

    // Global file: equal values under old + new allowed; unequal values -> FG2034.
    let eq_global = "[builds]\nram-budget = \"4GiB\"\n[ram]\nbudget = \"4GiB\"\n";
    let s_eq = Setup::new(
        &[("fastgate.toml", TARGET)],
        &[("fastgate.toml", eq_global)],
    );
    let g = fastgate_workspace::config::load_global(s_eq.home.path()).expect("equal global ok");
    assert_eq!(
        g.global.ram.budget.as_ref().map(|b| b.value.as_str()),
        Some("4GiB")
    );

    let neq_global = "[builds]\nram-budget = \"4GiB\"\n[ram]\nbudget = \"8GiB\"\n";
    let s_neq = Setup::new(
        &[("fastgate.toml", TARGET)],
        &[("fastgate.toml", neq_global)],
    );
    let err = fastgate_workspace::config::load_global(s_neq.home.path())
        .expect_err("unequal global fails");
    assert_eq!(err[0].code.id, "FG2034", "{err:?}");
}

#[test]
fn testing_is_a_silent_alias_of_test() {
    let text = format!("[testing]\nbudget = \"9s\"\nfail-fast = false\n{TARGET}");
    let s = Setup::new(&[("fastgate.toml", &text)], &[]);
    let l = s.load(&[], &[]).expect("testing alias loads");
    assert_eq!(l.config.budget, Duration::from_secs(9));
    assert!(!l.config.fail_fast);
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
}

#[test]
fn min_version_stops_before_unknown_keys_and_checks_format_and_role() {
    let future =
        format!("[general]\nmin-version = \"0.2.0\"\n[future-section]\nunknown = 1\n{TARGET}");
    let s = Setup::new(&[("fastgate.toml", &future)], &[]);
    let mut opts = s.options(&[], &[]);
    opts.running_version = Some("0.1.214".into());
    let err = load(&opts).expect_err("older binary must stop");
    assert_eq!(err.len(), 1, "stopped before unknown keys: {err:?}");
    assert_eq!(err[0].code.id, "FG2035");
    assert!(err[0].cause.contains("0.2.0"));
    assert!(err[0].cause.contains("0.1.214"));

    // Equal or newer version passes (without the unknown section).
    let ok_cfg = format!("[general]\nmin-version = \"9.1.214\"\n{TARGET}");
    let s_ok = Setup::new(&[("fastgate.toml", &ok_cfg)], &[]);
    let mut opts = s_ok.options(&[], &[]);
    opts.running_version = Some("9.1.214".into());
    assert!(load(&opts).is_ok());

    // Malformed min-version fails with FG2013.
    let bad = format!("[general]\nmin-version = \"0.2\"\n{TARGET}");
    let s_bad = Setup::new(&[("fastgate.toml", &bad)], &[]);
    let err = s_bad.load(&[], &[]).expect_err("bad semver");
    assert_eq!(err[0].code.id, "FG2013", "{err:?}");

    // min-version in local or global is refused with FG2018.
    let s_local = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (
                "fastgate.local.toml",
                "[general]\nmin-version = \"0.1.0\"\n",
            ),
        ],
        &[],
    );
    let err = s_local.load(&[], &[]).expect_err("min-version in local");
    assert_eq!(err[0].code.id, "FG2018", "{err:?}");
}

#[test]
fn a_config_written_for_a_release_older_than_the_oldest_read_stops_with_the_migrate_hint() {
    let old =
        format!("[general]\nmin-version = \"0.4.1\"\n[future-section]\nunknown = 1\n{TARGET}");
    let s = Setup::new(&[("fastgate.toml", &old)], &[]);
    let mut opts = s.options(&[], &[]);
    opts.running_version = Some("9.0.0".into());
    let err = load(&opts).expect_err("a config this release no longer reads must stop");
    assert_eq!(err.len(), 1, "stopped before any other error: {err:?}");
    assert_eq!(err[0].code.id, "FG2060");
    assert_eq!(
        err[0].cause,
        format!(
            "this config was written for fastgate 0.4.1; fastgate 9.0.0 reads configs from \
             {OLDEST_CONFIG} on; run fastgate config migrate"
        )
    );
    // A build that does not know its own version still knows what it reads.
    let err = s.load(&[], &[]).expect_err("no version, same floor");
    assert_eq!(err[0].code.id, "FG2060");
    assert!(
        err[0].cause.contains("this fastgate reads configs from"),
        "{err:?}"
    );
}

#[test]
fn a_config_migrated_to_the_oldest_read_loads_on_a_build_that_cannot_tell_its_version() {
    let old = format!("[general]\nmin-version = \"0.4.1\"\n{TARGET}");
    let s = Setup::new(&[("fastgate.toml", &old)], &[]);
    let err = s.load(&[], &[]).expect_err("older than the oldest read");
    assert_eq!(err[0].code.id, "FG2060", "{err:?}");
    let options = fastgate_workspace::config::migrate::MigrateOptions {
        version: Some(OLDEST_CONFIG),
        ..Default::default()
    };
    let find = fastgate_workspace::config::Find::File(s.project.path().join("fastgate.toml"));
    fastgate_workspace::config::migrate::migrate_project(&find, None, None, options)
        .expect("migrate");
    let loaded = s.load(&[], &[]);
    assert!(loaded.is_ok(), "{:?}", loaded.err());
}

#[test]
fn a_config_written_for_the_oldest_read_or_with_no_min_version_loads() {
    for general in [
        format!("[general]\nmin-version = \"{OLDEST_CONFIG}\"\n"),
        String::new(),
    ] {
        let text = format!("{general}{TARGET}");
        let s = Setup::new(&[("fastgate.toml", &text)], &[]);
        let mut opts = s.options(&[], &[]);
        opts.running_version = Some("9.0.0".into());
        let loaded = load(&opts);
        assert!(loaded.is_ok(), "{general}: {:?}", loaded.err());
    }
}

#[test]
fn per_key_file_roles_split_general_cache_ram_and_retention() {
    // [general] tier and show-insights allowed in local/global; id refused in local/global.
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (
                "fastgate.local.toml",
                "[general]\ntier = \"heavy\"\nshow-insights = false\n",
            ),
        ],
        &[(
            "fastgate.toml",
            "[general]\nshow-insights = true\n[cache]\nenv-mode = \"strict\"\npass-env = [\"APP_ENV\"]\nstrip-session-env = [\"MY_SID\"]\n",
        )],
    );
    let l = s
        .load(&[], &[])
        .expect("shared keys allowed in local & global");
    assert!(!l.config.show_insights);

    // Project-only [cache] keys in global warn (FG2010) and are ignored so they never break other projects.
    let s_bad_cache = Setup::new(
        &[("fastgate.toml", TARGET)],
        &[(
            "fastgate.toml",
            "[cache]\nexclude = [\".tmp\"]\ngit-ignore = false\ninclude-ignored = [\"x\"]\ndefault-excludes = false\n",
        )],
    );
    let l_cache = s_bad_cache
        .load(&[], &[])
        .expect("project-only cache keys in global warn and load");
    let fg2010: Vec<_> = l_cache
        .warnings
        .iter()
        .filter(|w| w.code.id == "FG2010")
        .collect();
    assert_eq!(fg2010.len(), 4, "{:?}", l_cache.warnings);
    assert!(l_cache.project.cache.git_ignore.value);

    // Machine-only keys are refused in project files with FG2018.
    for section in [
        "[ram]\nbudget = \"4GiB\"\n",
        "[retention]\nmax-trace-bytes = 7\n",
        "[retention]\nclean-old-builds = false\n",
    ] {
        let s_proj = Setup::new(&[("fastgate.toml", &format!("{section}{TARGET}"))], &[]);
        let err = s_proj.load(&[], &[]).expect_err(section);
        assert_eq!(err[0].code.id, "FG2018", "{section}: {err:?}");
    }
}

#[test]
fn global_file_accepts_every_global_section_without_warnings() {
    let global = "\
[general]
tier = \"fast\"
show-insights = false

[test]
budget = \"20s\"
fail-fast = false
parallel = true

[rust]
parallel = false

[rust.test]
parallel = true
budget = \"25s\"
build-once = true
one-target = \"alone\"

[rust.test.profile]
opt-level = 0
debug = \"project\"
incremental = true

[go]
parallel = true

[go.test]
parallel = true
budget = \"15s\"

[cache]
strip-session-env = [\"CUSTOM_SESSION\"]
env-mode = \"inherit\"
pass-env = [\"DISPLAY\"]

[ram]
budget = \"8GiB\"

[retention]
max-pass-bytes = 1048576
max-trace-bytes = 2097152

[reserve]
cpu = \"2\"
";
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[("fastgate.toml", global)]);
    let g = fastgate_workspace::config::load_global(s.home.path()).expect("global loads");
    assert!(g.warnings.is_empty(), "{:?}", g.warnings);
    assert_eq!(
        g.global.ram.budget.as_ref().map(|b| b.value.as_str()),
        Some("8GiB")
    );
    assert_eq!(g.global.retention.max_pass_bytes, 1_048_576);
    let l = s.load(&[], &[]).expect("project + full global loads");
    assert!(l.warnings.is_empty(), "{:?}", l.warnings);
    assert!(!l.config.show_insights);
}
