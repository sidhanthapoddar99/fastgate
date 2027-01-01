use super::{Command, run};
use crate::{CacheAmount, RebuildAdvice, recurring_builds};
use fastgate_base::rebuilt::{Cause, Rebuilt};

const GB: u64 = 1_000_000_000;

fn advice(runs: &[Command]) -> Vec<RebuildAdvice> {
    recurring_builds(&runs.iter().collect::<Vec<_>>())
}

/// The run `n`, with one build that had this cause.
fn built(n: i64, cause: Cause) -> Command {
    let mut c = run(&n.to_string(), n);
    c.targets[0].rebuilt.push(Rebuilt {
        cause: Some(cause),
        packages: 4,
        written_bytes: Some(GB),
        wall_ms: 20_000,
        programs: [
            ("api".into(), 40_000_000),
            ("shop::cart".into(), 160_000_000),
        ]
        .into(),
    });
    c
}

fn edit(n: i64, content: &str) -> Command {
    let (package, content) = ("core".to_owned(), content.to_owned());
    let users = 6;
    built(
        n,
        Cause::Edit {
            package,
            users,
            content,
        },
    )
}

fn commit(n: i64, packages: &[&str]) -> Command {
    let watches = packages.iter();
    let watches = watches.map(|name| ((*name).to_owned(), vec!["logs/HEAD".to_owned()]));
    built(
        n,
        Cause::Git {
            watches: watches.collect(),
        },
    )
}

fn measured(run: &mut Command) -> &mut Rebuilt {
    &mut run.targets[0].rebuilt[0]
}

#[test]
fn five_edits_of_a_package_that_others_use_name_it_with_what_each_edit_costs() {
    let mut runs: Vec<_> = (1..)
        .zip(["a", "b", "c", "d", "d"])
        .map(|(n, content)| edit(n, content))
        .collect();
    assert!(advice(&runs).is_empty(), "the same edit in two checkouts");
    runs.push(edit(6, "e"));
    let rows = advice(&runs);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!((row.code, row.package.as_str()), ("FG6924", "core"));
    assert_eq!((row.edits, row.runs), (Some(5), 6));
    assert_eq!((row.users, row.packages), (Some(6), 4));
    assert_eq!(row.written_bytes, Some(6 * GB));
    assert_eq!(row.average_bytes, Some(6 * GB / 5));
    assert_eq!((row.time_ms, row.average_ms), (120_000, 24_000));
    assert_eq!(row.programs[0].name, "shop::cart");
    assert_eq!(row.programs[0].total_bytes, 960_000_000);
    assert!(row.message.contains("shop::cart (915.5 MiB)"));
    assert_eq!(row.brief().amount, CacheAmount::Written(6 * GB));
}

#[test]
fn edits_that_build_little_or_nothing_of_another_package_give_no_advice() {
    let runs = || -> Vec<_> { (1..=5).map(|n| edit(n, &n.to_string())).collect() };
    assert_eq!(advice(&runs()).len(), 1);
    let changes: [fn(&mut Rebuilt); 4] = [
        |build| build.written_bytes = Some(GB - 1),
        |build| build.written_bytes = None,
        |build| build.packages = 1,
        |build| {
            if let Some(Cause::Edit { users, .. }) = &mut build.cause {
                *users = 1;
            }
        },
    ];
    for (at, change) in changes.into_iter().enumerate() {
        let mut runs = runs();
        runs.iter_mut().for_each(|run| change(measured(run)));
        assert!(advice(&runs).is_empty(), "change {at}");
    }
}

#[test]
fn three_runs_that_built_a_package_only_for_git_name_it_and_what_it_watches() {
    let runs: Vec<_> = (1..=3).map(|n| commit(n, &["version", "web"])).collect();
    assert!(advice(&runs[..2]).is_empty(), "two runs");
    let rows = advice(&runs);
    let told: Vec<_> = rows.iter().map(|row| (row.code, &*row.package)).collect();
    assert_eq!(told, [("FG6930", "version"), ("FG6930", "web")]);
    let row = &rows[0];
    assert_eq!((row.runs, row.edits), (3, None));
    assert_eq!((&*row.watches[0], &*row.also[0]), ("logs/HEAD", "web"));
    assert_eq!(row.written_bytes, Some(3 * GB));
    assert!(
        row.message
            .contains("web again, and each of them watches Git too")
    );
    let brief = row.brief();
    assert!(
        brief.title.contains("up to 3 other packages"),
        "{}",
        brief.title
    );
    assert!(brief.action.contains("`logs/HEAD`"), "{}", brief.action);
}

#[test]
fn a_build_for_git_counts_by_its_time_where_nobody_counts_the_bytes() {
    let mut runs: Vec<_> = (1..=3).map(|n| commit(n, &["version"])).collect();
    runs.iter_mut()
        .for_each(|run| measured(run).written_bytes = None);
    let rows = advice(&runs);
    assert_eq!(rows[0].written_bytes, None);
    assert_eq!(rows[0].brief().amount, CacheAmount::Check(60_000));
    measured(&mut runs[0]).wall_ms = 19_999;
    assert!(advice(&runs).is_empty(), "less than a minute in all");
}

#[test]
fn a_build_with_several_causes_counts_for_neither() {
    let mut runs: Vec<_> = (1..=5).map(|n| edit(n, &n.to_string())).collect();
    runs.extend((6..=8).map(|n| commit(n, &["version"])));
    assert_eq!(advice(&runs).len(), 2);
    runs.iter_mut().for_each(|run| measured(run).cause = None);
    assert!(advice(&runs).is_empty());
}
