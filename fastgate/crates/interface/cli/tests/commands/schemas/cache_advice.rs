//! The same advice from an isolated project history in text and JSON.

use super::{bundled, check, insights::tracked_sample, validator};
use crate::common::code;

fn cache_history(project: &str, n: i64) -> fastgate_analytics::commands::Command {
    use fastgate_analytics::commands::WhyRan;
    use fastgate_base::rebuilt::Rebuilt;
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
        edited_package: Some("core".into()),
        programs: [
            ("api".into(), 40_000_000),
            ("shop::cart".into(), 160_000_000),
        ]
        .into(),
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
    assert!(action.to_lowercase().contains("at most"), "{action}");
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
fn improve_reports_four_cache_findings_with_details_in_json() {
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
        ("misses", "FG6925"),
        ("changes", "FG6926"),
    ] {
        let rows = doc[key].as_array().expect("advice");
        let row = rows
            .iter()
            .find(|r| r["code"] == id)
            .unwrap_or_else(|| panic!("{id} missing in {doc}"));
        assert!(row["message"].as_str().is_some_and(|s| !s.is_empty()));
        if id != "FG6924" {
            check_three_lines(&text, id);
        }
        let words = row["next"].as_array().unwrap();
        let args: Vec<_> = words.iter().skip(1).map(|s| s.as_str().unwrap()).collect();
        assert_eq!(code(&sample.run(&args)), 0, "{args:?}");
    }
    check_compact_output(&text, &doc);
}

fn check_compact_output(text: &str, doc: &serde_json::Value) {
    assert!(text.contains("1.1 GiB  FG6923  shop.unit: green runs wrote 381.5 MiB (median)"));
    // The one that is a warning stands on top, as each run shows it.
    assert!(text.starts_with("warning FG6924  "), "{text}");
    let warning =
        "  core: 953.7 MiB\n  core: 5 edits rebuilt the same 2 test programs\n  next: Move";
    assert!(text.contains(warning), "{text}");
    assert_eq!(doc["warnings"][0]["code"], "FG6924", "{doc}");
    assert_eq!(doc["warnings"][0]["cost"]["bytes"], 1_000_000_000);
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
    assert_eq!(doc["rebuilds"][0]["ceiling_bytes"], 1_000_000_000);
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

/// A run reads no history for a warning. The look after the first answer of a day does, and every
/// later run repeats what it found.
#[test]
fn the_look_of_the_day_finds_the_warning_that_the_next_run_shows() {
    let (sample, project) = tracked_sample();
    let runs: Vec<_> = (1..=5).map(|n| cache_history(&project, n)).collect();
    sample.keep(&runs);
    let shown = || {
        let (doc, out) = sample.json(&["run"]);
        assert_eq!(code(&out), 0, "{doc}");
        check(&validator(&bundled("run.json")), &doc, "open warnings");
        let all = doc["warnings"].as_array().expect("the open warnings");
        all.iter().any(|one| one["code"] == "FG6924")
    };
    assert!(!shown(), "nobody looked yet");
    assert!(shown(), "the look after the first answer found it");
}
