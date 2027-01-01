use super::*;
use crate::Rule;
use crate::findings::findings;
use fastgate_analytics::commands::{Busy, Cases, Held, Parts, Phases, Waits};
use fastgate_analytics::local_time::Day;
use fastgate_analytics::outcome;
use fastgate_base::rerun_cause::{RecipeCause, RerunCause};
use fastgate_base::starter::Starter;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn test_cmd(id: &str, started_ms: i64, whole: Duration) -> Command {
    Command {
        id: id.into(),
        short_id: Some(format!("s-{id}")),
        project: "proj-1".into(),
        started_ms,
        saved_ms: None,
        uncommitted: None,
        command: "run".into(),
        args: Some(vec!["--all".into()]),
        started_by: Starter::Unknown,
        worktree: "/w".into(),
        commit: None,
        filter: None,
        fastgate: "0.9.2".into(),
        report: None,
        exit: 0,
        whole,
        parts: Ok(Parts {
            waited: Duration::ZERO,
            ready: Duration::ZERO,
            built: Duration::ZERO,
            tested: whole,
            finished: Duration::ZERO,
        }),
        wait_reason: None,
        wait_kind: None,
        edited: None,
        grant_bytes: None,
        grant_threads: Some(4),
        widths: None,
        targets: Vec::new(),
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
    }
}

fn test_target(name: &str, start: u64, end: u64) -> TargetCost {
    let wall = secs(end - start);
    TargetCost {
        kind: "test".into(),
        target: name.into(),
        status: outcome::PASSED.into(),
        span: Some((secs(start), secs(end))),
        wall,
        cases: Some(Cases::default()),
        writes: Err("not measured".into()),
        cpu: Ok(Busy {
            cpu: wall,
            waiting: None,
        }),
        phases: Ok(Phases::default()),
        waits: Waits {
            others: Some(Duration::ZERO),
        },
        held: Held::default(),
        why_ran: None,
        ram_bytes: None,
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        placement: None,
        peak_bytes: None,
        average_bytes: None,
        log: None,
    }
}

fn with_recipe_cause(mut t: TargetCost, rc: RecipeCause) -> TargetCost {
    t.rerun_cause = Some(RerunCause { recipes: vec![rc] });
    t
}

fn proven_rc(recipe: &str, opened: &str, changed: &str) -> RecipeCause {
    RecipeCause {
        recipe: recipe.into(),
        changed: vec![changed.into()],
        changed_count: 1,
        opened_dirs: if opened.is_empty() {
            Vec::new()
        } else {
            vec![opened.into()]
        },
        unopened_proven: true,
        build_known: true,
        only_recipe_changed: true,
        watch_complete: true,
        ..Default::default()
    }
}

fn two_group_run(id: &str, started_ms: i64, changed: &str) -> Command {
    let mut run = test_cmd(id, started_ms, secs(20));
    run.targets = vec![
        with_recipe_cause(
            test_target("app.a", 0, 20),
            proven_rc("stage", "copy/a", changed),
        ),
        with_recipe_cause(
            test_target("app.b", 0, 15),
            proven_rc("stage", "copy/b", changed),
        ),
        test_target("app.needed", 0, 5),
    ];
    run
}

#[test]
fn groups_two_targets_into_one_finding_with_reads_lines_and_replay_wording() {
    let r1 = two_group_run("r1", 1_000, "copy/other/x.txt");
    let r2 = two_group_run("r2", 2_000, "copy/other/y.txt");
    let runs = [&r1, &r2];
    let list = causes(&runs);
    assert_eq!(list.len(), 1, "{list:?}");
    let c = &list[0];
    assert_eq!(
        (
            c.recipe.as_str(),
            c.targets.len(),
            c.wall_ms,
            c.replay_runs,
            c.replay_kept,
            c.replay_saved_ms,
        ),
        ("stage", 2, 30_000, 2, 2, 30_000)
    );
    for needle in [
        "reads: ['copy/a/**']",
        "reads: ['copy/b/**']",
        "in the 2 kept runs this line would have saved",
        "Change a file that the tests need and see them run.",
    ] {
        assert!(c.recommendation.contains(needle), "{}", c.recommendation);
    }
    assert!(
        !c.recommendation.to_lowercase().contains("safe"),
        "{}",
        c.recommendation
    );

    let days: [Day; 0] = [];
    let found = findings(&runs, &days, 10);
    let recipe_findings: Vec<_> = found
        .first
        .iter()
        .filter(|f| f.rule == Rule::UnopenedRecipe)
        .collect();
    assert_eq!(recipe_findings.len(), 1);
    assert_eq!(recipe_findings[0].time_ms, 30_000);
    assert!(recipe_findings[0].message.contains("reads: ['copy/a/**']"));
}

#[test]
fn up_to_date_build_includes_built_from_and_listed_subfolder_in_reads_line() {
    let mut rc = proven_rc("stage", "", "copy/other/x.txt");
    rc.built_dirs = vec!["copy/crates/core/src".into()];
    rc.built_root_files = vec!["copy/Cargo.toml".into()];
    rc.listed_dirs = vec!["copy/fixtures".into()];
    let mut r1 = test_cmd("r1", 1_000, secs(20));
    r1.targets = vec![with_recipe_cause(test_target("rust.unit", 0, 20), rc)];
    let runs = [&r1];
    let list = causes(&runs);
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0].targets[0].advice,
        TargetAdvice::Reads {
            patterns: vec![
                "copy/Cargo.toml".into(),
                "copy/crates/core/src/**".into(),
                "copy/fixtures/**".into(),
            ],
            line: "reads: [copy/Cargo.toml, 'copy/crates/core/src/**', 'copy/fixtures/**']".into(),
            replay_reused: 1,
            replay_total: 1,
        }
    );
}

#[test]
fn listed_top_folder_and_unknown_build_keep_finding_without_reads_line() {
    let mut top = proven_rc("stage", "copy/a", "copy/other/x.txt");
    top.top_folder_listed = true;
    let mut r1 = test_cmd("r1", 1_000, secs(20));
    r1.targets = vec![with_recipe_cause(test_target("app.top", 0, 20), top)];
    let list = causes(&[&r1]);
    assert_eq!(list.len(), 1);
    assert!(matches!(
        list[0].targets[0].advice,
        TargetAdvice::TrimRecipe { .. }
    ));
    assert!(
        list[0].recommendation.contains("copy less"),
        "{}",
        list[0].recommendation
    );
    assert!(
        !list[0].recommendation.contains("reads: ["),
        "{}",
        list[0].recommendation
    );

    let mut no_build = proven_rc("stage", "copy/a", "copy/other/x.txt");
    no_build.build_known = false;
    let mut r2 = test_cmd("r2", 2_000, secs(20));
    r2.targets = vec![with_recipe_cause(test_target("go.unit", 0, 20), no_build)];
    let list = causes(&[&r2]);
    assert_eq!(list.len(), 1);
    assert!(matches!(
        list[0].targets[0].advice,
        TargetAdvice::NoLine { .. }
    ));
    assert!(
        !list[0].recommendation.contains("reads: ["),
        "{}",
        list[0].recommendation
    );
}

#[test]
fn unproven_recipe_change_produces_no_finding() {
    let mut rc = proven_rc("stage", "copy/a", "copy/other/x.txt");
    rc.unopened_proven = false;
    let mut r1 = test_cmd("r1", 1_000, secs(20));
    r1.targets = vec![with_recipe_cause(test_target("app.a", 0, 20), rc)];
    let runs = [&r1];
    assert!(causes(&runs).is_empty());
    let days: [Day; 0] = [];
    let found = findings(&runs, &days, 10);
    assert!(found.first.iter().all(|f| f.rule != Rule::UnopenedRecipe));
}

#[test]
fn improve_requires_repeated_proof_and_measured_time_even_for_a_small_recipe() {
    let one = two_group_run("one", 1000, "copy/other/x.txt");
    let mut two = two_group_run("two", 2000, "copy/other/y.txt");
    let seen = |runs: &[&Command]| {
        crate::for_improve(runs, &[])
            .first
            .iter()
            .any(|f| f.rule == Rule::UnopenedRecipe && f.title.contains("FG6926"))
    };
    assert!(!seen(&[&one]));
    two.whole = secs(10000);
    assert!(seen(&[&one, &two]));
    two.args = Some(vec!["--no-cache".into()]);
    assert!(!seen(&[&one, &two]));
    two.args = None;
    for target in &mut two.targets {
        if let Some(cause) = &mut target.rerun_cause {
            cause.recipes[0].watch_complete = false;
        }
    }
    assert!(!seen(&[&one, &two]));
}

#[test]
fn setup_and_incomplete_spans_never_count_as_savings() {
    let mut run = test_cmd("one", 1000, secs(100));
    let proven = BTreeSet::from(["app"]);
    run.targets = vec![test_target("app", 80, 100)];
    assert_eq!(critical_path_saved(&run, &proven), secs(20));
    let mut unknown = test_target("other", 50, 99);
    unknown.span = None;
    run.targets.push(unknown);
    assert_eq!(critical_path_saved(&run, &proven), Duration::ZERO);
}
