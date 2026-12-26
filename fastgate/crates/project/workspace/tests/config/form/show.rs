//! `config show` speaks in the words of the project's files.

use super::Project;
use fastgate_workspace::config::show::{Row, effective, secret_values, set_values};
use fastgate_workspace::config::{FlagValue, Loaded, load};

fn text(row: &Row) -> String {
    let from = row.from_key.as_ref();
    let from = from.map_or_else(String::new, |key| format!("from {key}, "));
    let mut text = format!("{} = {} {from}{}", row.key, row.value, row.source);
    for lost in &row.overrides {
        text.push_str(&format!(" over {} {}", lost.value, lost.source));
    }
    text
}

fn project() -> Project {
    Project::new(&[
        (
            ".fastgate/fastgate.yaml",
            "checks:\n  env: { V: 1.10 }\n  case-limit: 45s\n",
        ),
        (
            ".fastgate/local/fastgate.yaml",
            "checks: { case-limit: 90s }\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [\"api/**\", \"lib/**\"]\nlimit: 20m\ncustom:\n  unit:\n    type: test\n    \
             run: [sh, \"{file}\"]\n    each: [api/*.sh]\n    env: { API_TOKEN: planted }\n",
        ),
        (
            ".fastgate/recipes/types.yaml",
            "run: [just, types]\nenv: { GEN_TOKEN: planted-too }\nwrites: [out/**]\n",
        ),
        (
            ".fastgate/skip.yaml",
            "- { case: a, reason: slow, until: 2999-01-01, check: api.unit }\n",
        ),
        ("api/main.sh", ""),
    ])
    .home(&[(
        "fastgate.yaml",
        "check-updates: false\nreserve: { cpu: 4 }\nresources: { container-memory: 512MiB }\n",
    )])
}

fn rows(rows: Vec<Row>) -> Vec<String> {
    rows.iter().map(text).collect()
}

#[test]
fn each_value_has_the_name_and_the_place_that_its_file_has() {
    let project = project();
    let home = project.home.path().join("fastgate.yaml");
    let home = home.display();
    let api = ".fastgate/boundaries/api.yaml";
    let mut shown = rows(set_values(&project.loaded()));
    shown.sort();
    let mut expected = vec![
        "checks.env.V = \"1.10\" .fastgate/fastgate.yaml:2:13".to_owned(),
        "checks.case-limit = \"90s\" .fastgate/local/fastgate.yaml:1:23 over \"45s\" \
         .fastgate/fastgate.yaml:3:15"
            .to_owned(),
        format!("api.paths = [\"api/**\",\"lib/**\"] {api}:1:8"),
        format!("api.limit = \"20m\" {api}:2:8"),
        format!("api.unit.type = \"test\" {api}:5:11"),
        format!("api.unit.run = [\"sh\",\"{{file}}\"] {api}:6:10"),
        format!("api.unit.each = [\"api/*.sh\"] {api}:7:11"),
        format!("api.unit.env.API_TOKEN = \"[redacted]\" {api}:8:23"),
        "recipes.types.run = [\"just\",\"types\"] .fastgate/recipes/types.yaml:1:6".to_owned(),
        "recipes.types.env.GEN_TOKEN = \"[redacted]\" .fastgate/recipes/types.yaml:2:19".to_owned(),
        "recipes.types.writes = [\"out/**\"] .fastgate/recipes/types.yaml:3:9".to_owned(),
        "skip[0] = {\"case\":\"a\",\"check\":\"api.unit\",\"reason\":\"slow\",\"until\":\"2999-01-01\"} \
         .fastgate/skip.yaml:1:3"
            .to_owned(),
        format!("check-updates = false {home}:1:16"),
        format!("reserve.cpu = 4 {home}:2:17"),
        format!("resources.container-memory = \"512MiB\" {home}:3:32"),
    ];
    expected.sort();
    assert_eq!(shown, expected);
}

#[test]
fn a_flag_is_the_source_and_shows_what_it_beat() {
    let loaded = project()
        .set(&["api.limit=1m", "reserve.cpu=0"])
        .expect("loads");
    let shown = rows(set_values(&loaded));
    let row = |key: &str| {
        let start = format!("{key} = ");
        shown
            .iter()
            .find(|row| row.starts_with(&start))
            .expect(key)
            .as_str()
    };
    assert_eq!(
        row("api.limit"),
        "api.limit = \"1m\" flag --set api.limit=1m over \"20m\" .fastgate/boundaries/api.yaml:2:8"
    );
    assert!(
        row("reserve.cpu").contains(" flag --set reserve.cpu=0 over 4 "),
        "{shown:?}"
    );
}

#[test]
fn a_flag_beats_a_variable_and_a_variable_beats_the_files() {
    let project = project();
    let mut options = project.options();
    let variable = ("FASTGATE_CASE_LIMIT".to_owned(), "4s".to_owned());
    options.env.insert(variable.0, variable.1);
    options.flags = vec![FlagValue::option("checks.case-limit", "5s")];
    let shown = rows(set_values(&load(&options).expect("loads")));
    let row = "checks.case-limit = \"5s\" flag --case-limit over \"4s\" env FASTGATE_CASE_LIMIT over \
               \"90s\" .fastgate/local/fastgate.yaml:1:23 over \"45s\" .fastgate/fastgate.yaml:3:15";
    assert!(shown.contains(&row.to_owned()), "{shown:#?}");
}

/// The normal values come in the same words, and no key of the older form is among them.
#[test]
fn effective_adds_the_normal_values_and_the_ones_from_wider_keys() {
    let loaded = project().loaded();
    let shown = rows(effective(&loaded));
    for row in [
        "checks.limit = \"60m\" built-in default",
        "checks.variables.mode = \"inherit\" built-in default",
        "api.unit.limit = \"20m\" from api.limit, .fastgate/boundaries/api.yaml:2:8",
        "api.unit.reuse = true from checks.reuse, built-in default",
        "recipes.types.limit = \"60m\" built-in default",
        "recipes.types.reuse = true built-in default",
        "show-insights = true built-in default",
    ] {
        assert!(
            shown.contains(&row.to_owned()),
            "{row}\n{}",
            shown.join("\n")
        );
    }
    // Only a command itself knows whether it uses several threads.
    let threads = shown.iter().filter(|row| row.contains("parallel"));
    assert_eq!(
        threads.collect::<Vec<_>>(),
        ["checks.parallel = true built-in default"]
    );
    known(&loaded);
    let empty = shown
        .iter()
        .filter(|row| row.contains(" = [] ") || row.contains(" = {} "));
    assert_eq!(
        empty.count(),
        0,
        "a key without a value says nothing: {shown:#?}"
    );
}

/// Every name that is shown is one that `config explain` knows, so a file can have it.
fn known(loaded: &Loaded) {
    use fastgate_workspace::config::explain::{Values, explain};
    let values = Values::from(loaded);
    for row in effective(loaded) {
        explain(&row.key, &values).unwrap_or_else(|why| panic!("{}: {why}", row.key));
    }
}

#[test]
fn an_export_hides_the_secrets_of_every_file_and_nothing_else() {
    let mut secrets = secret_values(&project().loaded());
    secrets.sort();
    secrets.dedup();
    assert_eq!(secrets, ["planted", "planted-too"]);
}
