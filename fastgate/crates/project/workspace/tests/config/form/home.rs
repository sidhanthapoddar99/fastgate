//! The settings this computer decides and how a wrong value is reported.

use super::{Project, texts};
use fastgate_workspace::config::{Loaded, asks_to_report, check_updates, load_global};

const HOME: &str = "fastgate.yaml";

fn project() -> Project {
    Project::new(&[(
        ".fastgate/boundaries/all.yaml",
        "paths: [\"**\"]\ncustom: { t: { type: test, run: [\"true\"] } }\n",
    )])
}

fn with_home(text: &str) -> Project {
    project().home(&[(HOME, text)])
}

/// The faults of the file by itself, which a project on the computer has too.
fn faults(text: &str) -> Vec<String> {
    let project = with_home(text);
    let own = texts(&load_global(project.home.path()).expect_err(text));
    let seen = project.faults();
    assert_eq!(own.len(), seen.len(), "{own:?}\n{seen:?}");
    own
}

#[test]
fn the_look_for_a_newer_version_is_on_until_the_file_turns_it_off_or_does_not_load() {
    assert!(check_updates(project().home.path()), "no file");
    for (text, looks) in [
        ("", true),
        ("show-insights: false\n", true),
        ("check-updates: true\n", true),
        ("check-updates: false\n", false),
        ("check-updates: \"no\"\n", false),
        ("check-updates: [\n", false),
    ] {
        let looked = check_updates(with_home(text).home.path());
        assert_eq!(looked, looks, "{text:?}");
    }
}

#[test]
fn the_question_about_a_fault_is_on_until_the_file_turns_it_off_or_does_not_load() {
    assert!(asks_to_report(project().home.path()), "no file");
    for (text, asks) in [
        ("", true),
        ("check-updates: false\n", true),
        ("ask-to-report: true\n", true),
        ("ask-to-report: false\n", false),
        ("ask-to-report: \"no\"\n", false),
        ("ask-to-report: [\n", false),
    ] {
        let asked = asks_to_report(with_home(text).home.path());
        assert_eq!(asked, asks, "{text:?}");
    }
}

#[test]
fn the_retired_run_graph_setting_says_how_to_upgrade() {
    for mode in ["off", "beside", "decide", "unknown"] {
        let project = project();
        let file = with_home(&format!("run-graph: {mode}\n"));
        let home = load_global(file.home.path()).map(|state| state.warnings);
        let overrides = project.with(&[("FASTGATE_RUN_GRAPH", mode)], &[]);
        let set = project.set(&[&format!("run-graph={mode}")]);
        let loaded = [file.load(), overrides, set].map(|r| r.map(|state| state.warnings));
        for result in [home].into_iter().chain(loaded) {
            assert_eq!(result.is_ok(), mode == "decide", "{mode}: {result:?}");
            let messages = result.unwrap_or_else(|errors| errors);
            assert_eq!(messages.len(), 1, "{mode}: {messages:?}");
            assert!(messages[0].cause.contains("remove"), "{messages:?}");
        }
    }
}

#[test]
fn a_project_is_told_where_a_key_of_the_computer_goes() {
    for (key, line) in [
        ("check-updates", "check-updates: false\n"),
        ("ask-to-report", "ask-to-report: false\n"),
        ("retention", "retention: { max-pass-bytes: 1 }\n"),
    ] {
        for file in ["fastgate.yaml", "local/fastgate.yaml"] {
            let project = project();
            super::write(&project.root.path().join(".fastgate"), &[(file, line)]);
            let faults = project.faults();
            let told = format!("`{key}` belongs to the computer");
            assert!(faults.len() == 1 && faults[0].contains(&told), "{faults:?}");
        }
    }
}

/// What a project resolves to is where a pass takes its settings from.
#[test]
fn what_the_computer_alone_decides_changes_nothing_of_a_project() {
    let resolved = |loaded: &Loaded| {
        let (project, config) = (loaded.project.clone(), loaded.config.clone());
        (project, config, loaded.tree.to_json())
    };
    // The same file twice, each other key behind the first one, so the first keeps its place.
    let project = with_home("show-insights: false\n");
    let without = project.loaded();
    assert!(!without.config.show_insights, "the shared key arrives");
    for more in [
        "check-updates: false\n",
        "reserve: { cpu: 4 }\nram: { budget: 1GiB }\nretention: { cache-days: 3 }\n",
    ] {
        let text = format!("show-insights: false\n{more}");
        super::write(project.home.path(), &[(HOME, &text)]);
        let with = project.loaded();
        assert_eq!(with.warnings, without.warnings, "{more}");
        assert_eq!(resolved(&without), resolved(&with), "{more}");
    }
}

#[test]
fn a_value_that_the_computer_cannot_use_is_a_fault_at_its_key() {
    for (key, text) in [
        ("reserve.cpu", "reserve: { cpu: lots }\n"),
        (
            "reserve.starve-after",
            "reserve: { starve-after: 5 parsecs }\n",
        ),
        ("ram.budget", "ram: { budget: 5 }\n"),
        ("ram.empty-after", "ram: { empty-after: 0h }\n"),
        ("ram.empty-after", "ram: { empty-after: later }\n"),
        ("retention.history-days", "retention: { history-days: 6 }\n"),
        ("retention.cache-days", "retention: { cache-days: 31 }\n"),
        ("retention.listed-runs", "retention: { listed-runs: 99 }\n"),
        (
            "vulnerabilities.refresh-days",
            "vulnerabilities: { refresh-days: 31 }\n",
        ),
        (
            "resources.container-memory",
            "resources: { container-memory: 0MiB }\n",
        ),
        ("checks.limit", "checks: { limit: soon }\n"),
    ] {
        let home = with_home(text);
        let found = load_global(home.home.path()).expect_err(key);
        let at = found[0].location.as_ref().and_then(|at| at.key.as_deref());
        assert_eq!((found.len(), at), (1, Some(key)), "{found:?}");
        assert_eq!(faults(text).len(), 1, "{key}");
    }
}

#[test]
fn the_file_is_read_in_its_own_words_and_a_key_of_another_version_is_left_out() {
    let text = "checks: { limit: 40m }\nretention: { history-days: 9 }\nreserve: { cpu: 4, later: 1 }\n\
                later: {}\n";
    let project = with_home(text);
    let loaded = load_global(project.home.path()).expect("it loads");
    let limit = loaded.global.checks.limit.as_ref();
    assert_eq!(limit.map(|limit| limit.value.as_str()), Some("40m"));
    assert_eq!(loaded.global.retention.history_days, 9);
    assert_eq!(loaded.global.reserve.cpu.value, "4");
    let warned = loaded.warnings.iter().filter_map(|fault| {
        let at = fault.location.as_ref()?;
        at.key.as_deref()
    });
    let mut warned: Vec<&str> = warned.collect();
    warned.sort_unstable();
    assert_eq!(warned, ["later", "reserve.later"]);
    assert_eq!(project.loaded().warnings.len(), 2);
}

/// What the machine says about itself, or a limit that projects take from it, leaves every pass
/// key unchanged.
#[test]
fn a_pass_counts_what_projects_take_from_the_machine_s_file_and_nothing_else() {
    let base = project().loaded();
    let target = base.config.runs.keys().next().expect("a target").to_owned();
    let expected = base.counted(&target);
    for own in [
        "",
        "# a word\n",
        "check-updates: false\nshow-insights: false\n",
        "retention: { history-days: 9, max-pass-bytes: 9000000 }\n",
        "reserve: { cpu: '10%' }\n",
        "ram: { budget: 8GiB }\n",
        "resources: { container-memory: 64MiB }\n",
        "checks: { case-limit: 9s, fail-fast: false }\n",
    ] {
        let loaded = with_home(own).loaded();
        assert_eq!(loaded.counted(&target), expected, "{own:?}");
    }
}

#[test]
fn an_idle_ram_checkout_expires_after_four_hours_unless_configured_otherwise() {
    for (setting, seconds) in [
        ("", Some(4 * 3600)),
        (", empty-after: 1h30m", Some(5400)),
        (", empty-after: never", None),
    ] {
        let project = with_home(&format!("ram: {{ budget: 4GiB{setting} }}\n"));
        let loaded = load_global(project.home.path()).unwrap();
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(
            loaded.global.ram.empty_after().unwrap(),
            seconds.map(std::time::Duration::from_secs)
        );
    }
}
