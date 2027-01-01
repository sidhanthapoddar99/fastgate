use super::super::list::Period;
use super::*;
use fastgate_analyze::Aside;
use fastgate_status::StatusSet;

fn row(id: &str, status: &str) -> Row {
    let by = |fastgate: &str, short_id: Option<&str>| {
        Some(ShownBy {
            fastgate: fastgate.into(),
            short_id: short_id.map(str::to_owned),
        })
    };
    Row {
        tracked: Tracked {
            key: "FG6918:test:cli-tests:".into(),
            id: id.into(),
            status: status.into(),
            seen: 12,
            missing: 0,
            first_ms: 1,
            first: by("1.0.0", None),
            last_seen_ms: Some(2),
            last: by("1.1.0", Some("0a1b2c3d4e5f")),
            set: Some(StatusSet {
                by: "fastgate".into(),
                at_ms: 3,
                fastgate: Some("2.0.0".into()),
            }),
            level: Level::Suggestion,
            told: None,
            ignored: None,
        },
        to_do: "split it into smaller targets".into(),
        message: None,
        next: Some(["fastgate", "plan", "--json"].map(str::to_owned).to_vec()),
        time_ms: Some(90_000),
        no_time: None,
    }
}

fn change(title: &str, time: Result<u64, NoTime>, suggestions: &[&str]) -> Change {
    Change {
        title: title.into(),
        target: Some("cli-tests".into()),
        kind: Some("test".into()),
        cause: None,
        code: None,
        time_ms: time.ok(),
        no_time: time.err(),
        sure: None,
        left_out: None,
        message: None,
        next: None,
        suggestions: suggestions.iter().map(|id| (*id).to_owned()).collect(),
        others: Vec::new(),
    }
}

fn list(changes: Vec<Change>, rows: Vec<Row>) -> List {
    let aside = changes.iter().filter(|c| c.left_out.is_some()).count();
    List {
        writes: Vec::new(),
        rebuilds: Vec::new(),
        misses: Vec::new(),
        ram: Vec::new(),
        period: Period {
            since_ms: 0,
            until_ms: 1,
        },
        left_out: (aside > 0).then(|| (aside, format!("{aside} with no measured gain"))),
        changes,
        warnings: warnings::open(rows.iter().map(|row| &row.tracked)),
        rows,
    }
}

/// An entry that says something itself.
fn told(id: &str, level: Level, status: &str) -> Row {
    let mut row = row(id, status);
    row.tracked.level = level;
    row.tracked.key = "FG2044:warning::tools".into();
    row.tracked.told = Some(fastgate_status::Told {
        check: None,
        subject: "tools".into(),
        cost: None,
        cause: "No boundary has it.".into(),
        next: "fastgate explain FG2044".into(),
    });
    row
}

#[test]
fn the_warnings_come_first_and_what_is_ignored_only_with_all() {
    let mut set_aside = told("cccc3333", Level::Warning, "ignored");
    set_aside.tracked.ignored = Some(fastgate_diag::Ignored {
        reason: "scripts".into(),
        by: Some("Robin".into()),
        on: "2027-01-01".into(),
        cost: None,
    });
    let rows = vec![
        told("aaaa1111", Level::Warning, "not-started"),
        told("bbbb2222", Level::Warning, "fixed"),
        set_aside,
    ];
    let one = change("web: review its slowest cases", Ok(90_000), &[]);
    let list = list(vec![one], rows);
    let said = text(&list, false, "1.1.0");
    assert!(
        said.starts_with("warning FG2044  aaaa1111  tools\n"),
        "{said}"
    );
    assert!(said.contains("what to change"), "{said}");
    assert!(!said.contains("cccc3333"), "{said}");
    let counts = "1 ignored, 1 closed. `fastgate improve --all` lists them\n";
    assert!(said.ends_with(counts), "{said}");
    let said = text(&list, true, "1.1.0");
    let ignored = "ignored FG2044  cccc3333  tools: scripts (by Robin on 2027-01-01)\n";
    assert!(said.contains(ignored), "{said}");
    assert!(said.contains("fixed FG2044  bbbb2222  tools\n"), "{said}");
}

#[test]
fn an_entry_has_its_time_and_under_it_each_suggestion_with_its_state_and_command() {
    let mut one = change(
        "cli-tests: set the end",
        Ok(90_000),
        &["aaaa1111", "bbbb2222"],
    );
    one.next = Some(["fastgate", "analyze"].map(str::to_owned).to_vec());
    let rows = vec![
        row("bbbb2222", "in-progress"),
        row("aaaa1111", "not-started"),
    ];
    let said = text(&list(vec![one], rows), false, "1.1.0");
    let history = "                    seen 12 times, first by 1.0.0 in a run that is not kept, last by 1.1.0 in run 0a1b2c3d4e5f
                    see more: fastgate plan --json
";
    let want = format!(
        "    time  what to change
   1m30s  cli-tests: set the end
          see more: fastgate analyze
          aaaa1111  not-started    split it into smaller targets
{history}          bbbb2222  in-progress    split it into smaller targets
{history}{TIMES}"
    );
    assert_eq!(said, want);
    assert!(text(&list(Vec::new(), Vec::new()), false, "1.1.0").starts_with("no suggestions yet"));
}

#[test]
fn what_is_left_out_is_counted_and_all_lists_it() {
    let one = change("web: review its slowest cases", Ok(90_000), &[]);
    let mut aside = change("api: find why its time varies", Err(NoTime::Unknown), &[]);
    aside.left_out = Some(Aside::NoGain);
    let list = list(vec![one, aside], Vec::new());
    let said = text(&list, false, "1.1.0");
    assert!(
        !said.contains("api:") && !said.contains("unknown"),
        "{said}"
    );
    let says = "left out: 1 with no measured gain. `fastgate improve --all` lists them\n";
    assert!(said.contains(says), "{said}");
    let said = text(&list, true, "1.1.0");
    let at = |what: &str| said.find(what).unwrap_or_else(|| panic!("{what}: {said}"));
    assert!(at("web:") < at("left out: 1 with no measured gain:\n"));
    assert!(at("gain:\n") < at(" unknown  api: find why its time varies\n"));
    assert!(said.ends_with(TIMES), "{said}");
}

#[test]
fn a_suggestion_left_out_of_an_entry_in_the_list_shows_with_all_alone() {
    let mut one = change("cli-tests: set the end", Ok(90_000), &["aaaa1111"]);
    one.others = vec!["cccc3333".into()];
    let rows = vec![row("aaaa1111", "not-started"), row("cccc3333", "gone")];
    let list = list(vec![one], rows);
    assert!(!text(&list, false, "2.0.0").contains("cccc3333"));
    let said = text(&list, true, "2.0.0");
    let gone = "cccc3333  gone           split it into smaller targets (fastgate 2.0.0 does not find it any more)\n";
    assert!(said.contains(gone), "{said}");
    // What is still open was found by another version.
    assert!(
        said.ends_with("fastgate 2.0.0 looks when the next run ends\n"),
        "{said}"
    );
}
