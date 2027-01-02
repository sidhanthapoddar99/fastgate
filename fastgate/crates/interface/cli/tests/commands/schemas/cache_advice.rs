//! The same advice from an isolated project history in text and JSON.

use super::{bundled, check, insights::tracked_sample, validator};
use crate::common::{code, looks::an_hour_later};

fn cache_history(project: &str, n: i64) -> fastgate_analytics::commands::Command {
    use fastgate_analytics::commands::WhyRan;
    use fastgate_base::rebuilt::{Cause, Rebuilt};
    use fastgate_base::rerun_cause::{RecipeCause, RerunCause};

    let id = format!("aaa{n:09}");
    let mut run = crate::commands::analyze::run(project, "/code/shop", &id, n);
    run.saved_ms = Some(run.started_ms - 1000);
    run.uncommitted = Some(2);
    let t = &mut run.targets[0];
    t.target = "shop.unit".into();
    t.writes = Ok((
        if n == 1 { 100_000_000 } else { 400_000_000 },
        "io.stat".into(),
    ));
    t.rebuilt.push(Rebuilt {
        cause: Some(Cause::Edit {
            package: "core".into(),
            users: 12,
            content: n.to_string(),
        }),
        packages: 9,
        written_bytes: Some(2_000_000_000),
        wall_ms: 20_000,
        programs: [("api".into(), 40_000_000)].into(),
    });
    t.rebuilt.push(Rebuilt {
        cause: Some(Cause::Git {
            watches: [("version".into(), vec!["logs/HEAD".into()])].into(),
        }),
        packages: 3,
        written_bytes: Some(100_000_000),
        wall_ms: 15_000,
        ..Rebuilt::default()
    });
    if n <= 2 {
        t.why_ran = Some(WhyRan {
            why: WhyRan::CHANGED.into(),
            changed: vec!["environment".into()],
            name: Some("PATH".into()),
        });
    } else {
        t.rerun_cause = Some(RerunCause {
            recipes: vec![RecipeCause {
                recipe: "stage".into(),
                changed: vec!["copy/other/x.txt".into()],
                changed_count: 1,
                opened_dirs: vec!["copy/cart".into()],
                unopened_proven: true,
                build_known: true,
                only_recipe_changed: true,
                watch_complete: true,
                ..Default::default()
            }],
        });
    }
    run
}

fn check_three_lines(text: &str, id: &str) {
    let mut lines = text.lines();
    let heading = lines
        .find(|line| line.contains(id))
        .expect("advice heading");
    assert_eq!(heading.find(id), Some(12), "{heading}");
    let action = lines.next().expect("what to change");
    let action = action.to_lowercase();
    let limits = ["at most", "on average", "fixed value"];
    assert!(limits.iter().any(|said| action.contains(said)), "{action}");
    let mut lines = lines.map(str::trim_start);
    let more = lines.position(|line| line.starts_with("see more: "));
    assert!(more.is_some_and(|between| between <= 1), "{heading}");
}

#[test]
fn repeated_mise_changes_get_toolchain_advice_but_commits_do_not() {
    use fastgate_cache::ordinary::{KeyedRun, Results, VerdictNote, VerdictScope, facts};
    use fastgate_store::{Home, ProjectId};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let home = Home::fixture(root.join("home"));
    let project = ProjectId::explicit("advice").unwrap();
    let store = Results::open_verdict(&home, &project).unwrap();
    let scope = VerdictScope {
        root,
        common_git_dir: root,
        project_prefix: "",
    };
    let key = |name: &str, value: &str| {
        let run = KeyedRun {
            action: &[],
            settings: &[],
            environment: &[],
            inputs: &[],
            whole: None,
            facts: &[(name.to_owned(), value.to_owned())],
        };
        store.verdict_key(scope, "t", run)
    };
    for (name, expected) in [(facts::MISE_TOOLS, 1), (facts::GIT, 0)] {
        let before = key(name, "one");
        store
            .keep_verdict_note(root, "t", Some(before), VerdictNote::default())
            .unwrap();
        let after = key(name, "two");
        let diff = store.verdict_changes(root, "t", &[&after]).unwrap();
        let advice = repeated_changes(&diff.parts);
        assert_eq!(advice.len(), expected, "{name}: {advice:?}");
        if let Some(row) = advice.first() {
            assert_eq!(row.input, "toolchain");
        }
    }
}

fn repeated_changes(parts: &[String]) -> Vec<fastgate_analyze::MissAdvice> {
    let runs = [1, 2].map(|n| {
        let mut run = cache_history("advice", n);
        let why = run.targets[0].why_ran.as_mut().unwrap();
        why.changed = parts.to_vec();
        why.name = None;
        run
    });
    fastgate_analyze::recurring_misses(&runs.each_ref())
}

#[test]
fn improve_reports_five_cache_findings_with_details_in_json() {
    let (sample, project) = tracked_sample();
    let runs: Vec<_> = (1..=5).map(|n| cache_history(&project, n)).collect();
    sample.keep(&runs);
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    check(&validator(&bundled("improve.json")), &doc, "cache advice");
    let out = sample.run(&["improve"]);
    let text = crate::common::stdout(&out);
    assert_eq!(code(&out), 0, "{text}");
    println!("{text}\n{doc}");
    for (key, id) in [
        ("writes", "FG6923"),
        ("rebuilds", "FG6924"),
        ("rebuilds", "FG6930"),
        ("misses", "FG6925"),
        ("changes", "FG6926"),
    ] {
        let rows = doc[key].as_array().expect("advice");
        let row = rows
            .iter()
            .find(|r| r["code"] == id)
            .unwrap_or_else(|| panic!("{id} missing in {doc}"));
        assert!(row["message"].as_str().is_some_and(|s| !s.is_empty()));
        if !["FG6924", "FG6930"].contains(&id) {
            check_three_lines(&text, id);
        }
        let words = row["next"].as_array().unwrap();
        let args: Vec<_> = words.iter().skip(1).map(|s| s.as_str().unwrap()).collect();
        assert_eq!(code(&sample.run(&args)), 0, "{args:?}");
    }
    check_warnings(&text, &doc);
    check_compact_output(&text, &doc);
}

/// Those that are warnings stand on top, as each run shows them.
fn check_warnings(text: &str, doc: &serde_json::Value) {
    assert!(text.starts_with("warning FG6924  "), "{text}");
    for (at, code, warning) in [
        (
            0,
            "FG6924",
            "  core: 9.3 GiB\n  core: 5 edits built it and up to 8 other packages again\n  next: ",
        ),
        (
            1,
            "FG6930",
            "  version: 476.8 MiB\n  version: 5 runs built it and up to 2 other packages again, and no file had changed\n  next: ",
        ),
    ] {
        assert!(text.contains(warning), "{text}");
        assert_eq!(doc["warnings"][at]["code"], code, "{doc}");
    }
    assert!(text.contains("It watches Git's `logs/HEAD`."), "{text}");
    assert_eq!(doc["warnings"][0]["cost"]["bytes"], 10_000_000_000_u64);
}

fn check_compact_output(text: &str, doc: &serde_json::Value) {
    assert!(text.contains("1.1 GiB  FG6923  shop.unit: green runs wrote 381.5 MiB (median)"));
    assert!(text.contains("48s  FG6925  PATH changed: 1 check missed its pass 2 times"));
    assert!(text.contains("At most 48s of check time across shop.unit."));
    assert!(!text.contains("would save") && !text.contains("counter includes"));
    assert!(
        doc["writes"][0]["message"]
            .as_str()
            .unwrap()
            .contains("counter includes")
    );
    assert_eq!(doc["writes"][0]["potential_bytes"], 1_200_000_000);
    assert!(doc["writes"][0].get("time_ms").is_none());
    let [edited, git] = [0, 1].map(|at| &doc["rebuilds"][at]);
    assert_eq!(edited["average_bytes"], 2_000_000_000);
    assert_eq!(
        (&edited["users"], &edited["edits"]),
        (&12.into(), &5.into())
    );
    assert_eq!(
        (&git["package"], &git["time_ms"]),
        (&"version".into(), &75_000.into())
    );
    assert_eq!(doc["misses"][0]["misses"], 2);
}

fn three_checks(project: &str) -> Vec<fastgate_analytics::commands::Command> {
    let mut runs: Vec<_> = (1..=6).map(|n| cache_history(project, n)).collect();
    for (i, run) in runs.iter_mut().enumerate() {
        let check = &mut run.targets[0];
        let (target, name, seconds) = [
            ("slow", "PATH", 9),
            ("fast", "PATH", 6),
            ("tiny", "HOME", 1),
        ][i / 2];
        check.target = target.into();
        check.wall = std::time::Duration::from_secs(seconds);
        check.rerun_cause = None;
        let mut why = fastgate_analytics::commands::WhyRan::new("changed");
        why.changed.push("environment".into());
        why.name = Some(name.into());
        check.why_ran = Some(why);
    }
    runs
}

#[test]
fn improve_groups_by_cause_and_keeps_short_checks_in_json() {
    let (sample, project) = tracked_sample();
    sample.keep(&three_checks(&project));
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    check(&validator(&bundled("improve.json")), &doc, "grouped misses");
    let rows = doc["misses"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["check_ms"], 18_000);
    assert_eq!(rows[1]["check_ms"], 12_000);
    for row in &rows[..2] {
        assert_eq!(row["group_checks"], 2);
        assert_eq!(row["group_misses"], 4);
        assert_eq!(row["group_check_ms"], 30_000);
    }
    assert_eq!(rows[2]["group_check_ms"], 2_000);
    let text = crate::common::stdout(&sample.run(&["improve", "--all"]));
    assert_eq!(text.matches("FG6925").count(), 1, "{text}");
    assert!(text.contains("30s  FG6925  PATH changed: 2 checks missed their pass 4 times"));
    assert!(text.contains("slow, fast"));
    assert!(!text.contains("HOME changed"));
}

#[test]
fn improve_pairs_outcomes_in_text_and_retains_both_write_rows() {
    let (sample, project) = tracked_sample();
    let mut runs: Vec<_> = (1..=6).map(|n| cache_history(&project, n)).collect();
    for run in &mut runs[3..] {
        run.exit = 1;
        run.targets[0].status = "failed".into();
        run.targets[0].writes = Ok((600_000_000, "io.stat".into()));
    }
    runs[0].targets[0].writes = Ok((400_000_000, "io.stat".into()));
    sample.keep(&runs);
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["writes"].as_array().unwrap().len(), 2);
    let text = crate::common::stdout(&sample.run(&["improve"]));
    assert_eq!(text.matches("FG6923").count(), 1, "{text}");
    assert!(text.contains("green runs wrote 381.5 MiB"));
    assert!(text.contains("red runs wrote 572.2 MiB"));
    let more = "see more: fastgate analyze time --by target --full";
    assert_eq!(text.matches(more).count(), 1);
}

/// A run reads no history for a warning. The look after an answer does, once an hour, and every later
/// run repeats what it found.
#[test]
fn the_look_of_the_hour_finds_the_warning_that_the_next_run_shows() {
    let (sample, project) = tracked_sample();
    let runs: Vec<_> = (1..=5).map(|n| cache_history(&project, n)).collect();
    let shown = || {
        let (doc, out) = sample.json(&["run"]);
        assert_eq!(code(&out), 0, "{doc}");
        check(&validator(&bundled("run.json")), &doc, "open warnings");
        let all = doc["warnings"].as_array().expect("the open warnings");
        all.iter().any(|one| one["code"] == "FG6924")
    };
    assert!(!shown(), "nothing is recorded yet");
    sample.keep(&runs);
    for _ in 0..2 {
        assert!(!shown(), "the last look was just now");
    }
    an_hour_later(&sample.home.path().join("fastgate"));
    assert!(!shown(), "the look comes after the answer");
    assert!(shown(), "the look after the last answer found it");
}

#[test]
fn improve_names_the_recurring_search_folder_and_how_to_leave_it_out() {
    let (sample, project) = tracked_sample();
    let mut runs = three_checks(&project);
    for run in &mut runs[..4] {
        let reason = run.targets[0].why_ran.as_mut().unwrap();
        reason.name = Some("PATH folder /opt/unused/bin".into());
    }
    sample.keep(&runs);
    let text = crate::common::stdout(&sample.run(&["improve"]));
    for part in [
        "30s",
        "2 checks missed their pass 4 times",
        "/opt/unused/bin",
        "checks.path.remove",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}
