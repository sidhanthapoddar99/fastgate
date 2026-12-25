//! `config show` names the source of every value, and what each value overrides.

use crate::config::form::{MAIN, Project};
use fastgate_workspace::config::show::set_values;

#[test]
fn an_overridden_value_lists_what_it_overrode() {
    let api = (".fastgate/boundaries/api.yaml", "paths: ['**']\n");
    let project = Project::new(&[(MAIN, "checks: { case-limit: 2s }\n"), api]);
    let env = [("FASTGATE_CASE_LIMIT", "4s")];
    let flags = [("checks.case-limit", "5s")];
    let loaded = project.with(&env, &flags).expect("loads");
    let rows = set_values(&loaded);
    let row = rows
        .iter()
        .find(|row| row.key == "checks.case-limit")
        .expect("the limit");
    assert_eq!(row.value, "5s");
    assert_eq!(row.source.to_string(), "flag --case-limit");
    let lost = row.overrides.iter();
    let lost: Vec<_> = lost
        .map(|lost| {
            (
                lost.value.as_str().unwrap_or_default(),
                lost.source.to_string(),
            )
        })
        .collect();
    assert_eq!(
        lost,
        [
            ("4s", "env FASTGATE_CASE_LIMIT".to_owned()),
            ("2s", format!("{MAIN}:1:23"))
        ]
    );
}
