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
    assert!(lines.next().unwrap().trim_start().starts_with("see more: "));
}

#[test]
fn improve_reports_four_cache_suggestions_in_three_lines_each_with_details_in_json() {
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
        check_three_lines(&text, id);
        let words = row["next"].as_array().unwrap();
        let args: Vec<_> = words.iter().skip(1).map(|s| s.as_str().unwrap()).collect();
        assert_eq!(code(&sample.run(&args)), 0, "{args:?}");
    }
    check_compact_output(&text, &doc);
}

fn check_compact_output(text: &str, doc: &serde_json::Value) {
    assert!(text.contains("1.1 GiB  FG6923  shop.unit: green runs wrote 381.5 MiB (median)"));
    assert!(text.contains("953.7 MiB  FG6924  core: 5 edits rebuilt the same 2 test programs"));
    assert!(text.contains("48s  FG6925  shop.unit: 2 misses after PATH changed"));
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
