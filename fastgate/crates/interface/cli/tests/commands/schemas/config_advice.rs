//! The advice whose answer is one line of config: a check whose passes never count, and Rust
//! builds that keep nothing in RAM.

use super::{bundled, check, insights::tracked_sample, validator};
use crate::common::{code, stdout, write};
use fastgate_analytics::commands::{Command, WhyRan};
use fastgate_analyze::{RamBudget, ram_advice};
use fastgate_base::ram_builds::{FOLDER_OUTSIDE, NO_BUDGET, NO_RAM};
use serde_json::json;

const DOCKER: &str =
    "the check always runs, because `docker` in `db.sh` has a state that no file shows";

/// A run of a Rust check whose script starts Docker, and whose build went to disk for `why`.
fn history(project: &str, n: i64, why: &str) -> Command {
    let mut run = crate::commands::analyze::run(project, "/code/shop", &format!("aaa{n:09}"), n);
    let check = &mut run.targets[0];
    check.target = "shop.unit".into();
    check.writes = Ok((3_000_000_000, "io.stat".into()));
    check.why_ran = Some(WhyRan {
        name: Some(DOCKER.into()),
        ..WhyRan::new(WhyRan::REFUSED)
    });
    let why = format!("a run of several kinds waits for no build lane{NO_RAM}{why}");
    check.placement = Some(("disk".into(), Some(why)));
    run
}

/// The line that starts with the code, and the two under it.
fn three_lines<'a>(text: &'a str, id: &str) -> [&'a str; 3] {
    let mut lines = text.lines().skip_while(|line| !line.contains(id));
    std::array::from_fn(|_| lines.next().unwrap_or_else(|| panic!("{id}: {text}")))
}

#[test]
fn improve_names_what_keeps_passes_and_ram_away_as_text_and_json() {
    let (sample, project) = tracked_sample();
    let budget = "ram: { budget: 8GiB }\n";
    write(sample.home.path(), "fastgate/fastgate.yaml", budget);
    let runs: Vec<_> = (1..=5)
        .map(|n| history(&project, n, FOLDER_OUTSIDE))
        .collect();
    sample.keep(&runs);
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    check(&validator(&bundled("improve.json")), &doc, "config advice");
    let text = stdout(&sample.run(&["improve"]));

    let changes = doc["changes"].as_array().unwrap();
    let refused = changes.iter().find(|row| row["code"] == "FG6927");
    let refused = refused.unwrap_or_else(|| panic!("{doc}"));
    assert_eq!(refused["cause"], "never_counts");
    assert_eq!(refused["time_ms"], 5 * 24_000);
    let [title, message, more] = three_lines(&text, "FG6927");
    assert!(title.contains("shop.unit"), "{title}");
    assert!(message.contains("`container-images: []`"), "{message}");
    assert!(more.contains("fastgate analyze run aaa"), "{more}");

    // Other systems keep no builds in RAM, so a budget there has nothing to say.
    let rows = doc["ram"].as_array().unwrap();
    assert_eq!(rows.len(), usize::from(cfg!(target_os = "linux")), "{doc}");
    let Some(row) = rows.first() else { return };
    assert_eq!((&row["code"], &row["runs"]), (&json!("FG6928"), &json!(5)));
    let [title, _, action] = three_lines(&text, "FG6928");
    assert!(title.starts_with("warning FG6928  "), "{title}");
    assert!(
        title.ends_with("  RAM cache for Rust builds: 14.0 GiB"),
        "{title}"
    );
    assert!(action.contains("`target-dir`"), "{action}");

    // The owner turns RAM off, and that is an answer.
    let off = "ram: { budget: 0GiB }\n";
    write(sample.home.path(), "fastgate/fastgate.yaml", off);
    let (doc, _) = sample.json(&["improve"]);
    assert_eq!(doc["ram"], json!([]), "{doc}");
}

#[test]
fn a_budget_to_set_fits_the_schema_and_the_config_takes_it_as_it_stands() {
    let (sample, project) = tracked_sample();
    let runs: Vec<_> = (1..=5).map(|n| history(&project, n, NO_BUDGET)).collect();
    let runs: Vec<&Command> = runs.iter().collect();
    let rows = ram_advice(&runs, &[], Some(RamBudget::Unset { suits_gib: 8 }));
    let (mut doc, _) = sample.json(&["improve"]);
    doc["ram"] = serde_json::to_value(&rows).unwrap();
    assert_eq!(doc["ram"][0]["code"], "FG6929");
    check(
        &validator(&bundled("improve.json")),
        &doc,
        "a budget to set",
    );

    let config = doc["ram"][0]["config"].as_str().unwrap();
    write(sample.home.path(), "fastgate/fastgate.yaml", config);
    let out = sample.run(&["config", "explain", "ram.budget"]);
    let read = stdout(&out);
    assert!(code(&out) == 0 && read.contains("8GiB"), "{read}");
    assert_eq!(doc["ram"][0]["next"], json!(["fastgate", "doctor"]));
}
