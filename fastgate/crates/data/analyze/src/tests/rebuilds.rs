use super::{Command, run};
use crate::recurring_builds;
use fastgate_base::rebuilt::Rebuilt;

fn built(save: i64) -> Command {
    let mut c = run(&save.to_string(), save);
    c.commit = Some("head".into());
    c.uncommitted = Some(1);
    c.saved_ms = Some(save);
    c.targets[0].rebuilt.push(Rebuilt {
        edited_package: Some("core".into()),
        programs: [
            ("api".into(), 40_000_000),
            ("shop::cart".into(), 160_000_000),
        ]
        .into(),
    });
    c
}

#[test]
fn counts_distinct_edits_of_one_package_and_one_program_set() {
    let mut runs = [1, 2, 3, 4, 4, 5, 6, 7].map(built);
    runs[5].targets[0].rebuilt[0].edited_package = Some("other".into());
    runs[6].targets[0].rebuilt[0].programs.remove("api");
    runs[7].edited = Some("changed while running".into());
    let advice = |runs: &[Command]| recurring_builds(&runs.iter().collect::<Vec<_>>());
    assert!(advice(&runs).is_empty());
    runs[7].edited = None;
    let rows = advice(&runs);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.edits, 5);
    assert_eq!(row.programs[0].name, "shop::cart");
    assert_eq!(row.programs[0].total_bytes, 800_000_000);
    assert_eq!(row.ceiling_bytes, 1_000_000_000);
    assert_eq!(row.average_bytes, 200_000_000);
    runs[7].targets[0].rebuilt[0]
        .programs
        .insert("api".into(), 39_999_999);
    assert!(advice(&runs).is_empty());
}
