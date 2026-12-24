//! What the units of a gate leave in the history: which ones a pass answered, how long the others
//! took and why they ran.

use super::Project;
use crate::common::{code, stderr};
use serde_json::Value;

/// The units of the newest gate as `sql` words them.
fn newest(project: &Project, sql: &str) -> Vec<String> {
    let home = project.sample.home.path().join("fastgate");
    let reader = fastgate_analytics::timings::open_reader_at(&home);
    let reader = reader.expect("the history opens").expect("a history");
    let sql = format!(
        "SELECT unit || '|' || {sql} FROM command_unit WHERE step = 'typecheck' AND command_id =
           (SELECT id FROM command_run ORDER BY started_ms DESC LIMIT 1) ORDER BY unit"
    );
    let mut statement = reader.connection().prepare(&sql).expect(&sql);
    let rows = statement.query_map([], |row| row.get::<_, String>(0));
    let rows = rows.expect(&sql).map(|row| row.expect("a text row"));
    rows.collect()
}

#[test]
fn a_gate_keeps_which_units_a_pass_answered_and_why_the_others_ran() {
    let project = Project::new();
    let gate = |args: &[&str]| {
        let out = project.run(&[&["gate", "--all"], args].concat());
        assert_eq!(code(&out), 0, "{}", stderr(&out));
    };
    let said = "status || '|' || reused || '|' || ifnull(why_ran, 'none') || '|' || ifnull(ran_changed, '')";
    gate(&[]);
    let first = newest(&project, said);
    let all = [
        "py|passed|0|first|",
        "ts|passed|0|first|",
        "ty|passed|0|first|",
    ];
    assert_eq!(first, all);
    let took = newest(&project, "CAST(time_ns AS TEXT)");
    let known = |row: &String| !row.ends_with("|0");
    assert!(took.iter().all(known), "{took:?}");

    project.write("web/a.ts", "export const a = 2\n");
    gate(&[]);
    assert_eq!(
        newest(&project, said),
        [
            "py|passed|1|none|",
            "ts|passed|0|changed|files",
            "ty|passed|1|none|"
        ]
    );
    let saved = newest(&project, "CAST(time_ns AS TEXT)");
    assert_eq!((&saved[0], &saved[2]), (&took[0], &took[2]), "of the first");

    let (doc, _) = project.sample.json(&["analyze", "graph"]);
    let checks = &doc["graph"]["kinds"][1];
    assert_eq!(checks["kind"], "typecheck", "{doc}");
    let told = |of: &str| {
        let number = |at: &str| checks[of].pointer(at).and_then(Value::as_u64);
        ["/times", "/time/recorded", "/core/recorded"].map(number)
    };
    // Nobody measures the processor time of a check.
    assert_eq!(told("both_run"), [Some(4), Some(4), Some(0)], "{doc}");
    assert_eq!(told("both_reuse"), [Some(2), Some(2), Some(0)], "{doc}");
}
