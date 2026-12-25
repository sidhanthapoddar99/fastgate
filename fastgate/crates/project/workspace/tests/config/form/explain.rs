//! `config explain`: which value is in force for a key, where it stands, and what lost to it.

use super::{MAIN, Project};
use fastgate_workspace::config::explain::{Explanation, Values, explain};
use fastgate_workspace::config::{Loaded, load_global};

const RUST: &str = "language: rust\npaths: [\"**\"]\n";

fn asked(loaded: &Loaded, key: &str) -> Explanation {
    explain(key, &Values::from(loaded)).unwrap_or_else(|why| panic!("{key}: {why}"))
}

/// `<value> <source>`, with the wider key that a value comes from, and then the other places.
fn said(explained: &Explanation) -> Vec<String> {
    let Some(held) = &explained.held else {
        return Vec::new();
    };
    let from = held.from_key.as_ref();
    let from = from.map_or_else(String::new, |key| format!("{key} "));
    let first = format!("{} {from}{}", held.value, held.source);
    let others = held.others.iter().map(|other| {
        let what = if other.counts { "also" } else { "lost" };
        format!("{what} {} {} {}", other.value, other.key, other.source)
    });
    [first].into_iter().chain(others).collect()
}

fn project() -> Project {
    let api = format!(
        "{RUST}limit: 20m\nresources: [db.main]\nplatform: wasm32-unknown-unknown\n\
         env: {{ MODE: api, API_TOKEN: planted }}\n\
         test: {{ unit: {{ limit: 5m, resources: [db.mail], env: {{ MODE: unit }} }}, slow: {{}} }}\n"
    );
    Project::new(&[
        (
            ".fastgate/fastgate.yaml",
            "checks:\n  case-limit: 45s\n  env: { MODE: all, REGION: eu }\n",
        ),
        (
            ".fastgate/languages/rust.yaml",
            "build-type: release\ncase-limit: 70s\n",
        ),
        (".fastgate/boundaries/api.yaml", &api),
        (
            ".fastgate/resources/db.yaml",
            "services: { main: { run: [serve] }, mail: { run: [serve] } }\n",
        ),
        (
            ".fastgate/local/fastgate.yaml",
            "checks: { case-limit: 90s }\n",
        ),
        (
            "Cargo.toml",
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
        ("src/lib.rs", ""),
    ])
    .home(&[(
        "fastgate.yaml",
        "check-updates: false\nreserve: { cpu: 4 }\nchecks: { limit: 40m }\n",
    )])
}

#[test]
fn the_nearest_value_wins_and_the_others_are_named() {
    let project = project();
    let loaded = project.loaded();
    let home = project.home.path().join("fastgate.yaml");
    let home = home.display();
    let api = ".fastgate/boundaries/api.yaml";
    for (key, held) in [
        (
            "checks.case-limit",
            vec![
                "\"90s\" .fastgate/local/fastgate.yaml:1:23".to_owned(),
                "lost \"45s\" checks.case-limit .fastgate/fastgate.yaml:2:15".to_owned(),
            ],
        ),
        (
            "api.unit.limit",
            vec![
                format!("\"5m\" {api}:7:24"),
                format!("lost \"20m\" api.limit {api}:3:8"),
                format!("lost \"40m\" checks.limit {home}:3:18"),
            ],
        ),
        (
            "api.slow.limit",
            vec![
                format!("\"20m\" api.limit {api}:3:8"),
                format!("lost \"40m\" checks.limit {home}:3:18"),
            ],
        ),
        (
            "api.slow.build-type",
            vec!["\"release\" languages.rust.build-type .fastgate/languages/rust.yaml:1:13".into()],
        ),
        (
            "api.slow.case-limit",
            vec![
                "\"70s\" languages.rust.case-limit .fastgate/languages/rust.yaml:2:13".into(),
                "lost \"90s\" checks.case-limit .fastgate/local/fastgate.yaml:1:23".into(),
                "lost \"45s\" checks.case-limit .fastgate/fastgate.yaml:2:15".into(),
            ],
        ),
        (
            "api.lint.platform",
            vec![format!(
                "\"wasm32-unknown-unknown\" api.platform {api}:5:11"
            )],
        ),
        (
            "api.unit.resources",
            vec![
                format!("[\"db.main\",\"db.mail\"] {api}:7:39"),
                format!("also [\"db.main\"] api.resources {api}:4:12"),
            ],
        ),
        (
            "api.unit.env.MODE",
            vec![
                format!("\"unit\" {api}:7:63"),
                format!("lost \"api\" api.env.MODE {api}:6:14"),
                "lost \"all\" checks.env.MODE .fastgate/fastgate.yaml:3:16".into(),
            ],
        ),
        (
            "api.env.API_TOKEN",
            vec![format!("\"[redacted]\" {api}:6:30")],
        ),
        ("checks.fail-fast", vec!["true built-in default".into()]),
        (
            "api.unit.parallel",
            vec!["true checks.parallel built-in default".into()],
        ),
        ("reserve.cpu", vec![format!("4 {home}:2:17")]),
        ("check-updates", vec![format!("false {home}:1:16")]),
        ("api.unit.packages", Vec::new()),
    ] {
        assert_eq!(said(&asked(&loaded, key)), held, "{key}");
    }
}

/// `config explain` reads the comments on the keys, and a run reads the lowered model.
#[test]
fn a_run_uses_the_value_that_is_explained() {
    let project = project();
    let loaded = project.loaded();
    for check in ["api.unit", "api.slow"] {
        let run = &loaded.config.runs[check];
        let value = |key: &str| {
            let explained = asked(&loaded, &format!("{check}.{key}"));
            explained.held.expect("a value").value
        };
        let limit = |key: &str| {
            let text = value(key);
            fastgate_base::duration::parse(text.as_str().expect("a text")).expect("a duration")
        };
        assert_eq!(run.timeout, limit("limit"), "{check}");
        assert_eq!(run.budget, Some(limit("case-limit")), "{check}");
        let env = value("env");
        for (name, text) in env.as_object().expect("a table") {
            if name != "API_TOKEN" {
                assert_eq!(
                    run.env.get(name).map(String::as_str),
                    text.as_str(),
                    "{name}"
                );
            }
        }
    }
}

#[test]
fn a_flag_beats_a_file_and_is_named() {
    let loaded = project().set(&["api.unit.limit=1m"]).expect("loads");
    let held = said(&asked(&loaded, "api.unit.limit"));
    assert_eq!(held[0], "\"1m\" flag --set api.unit.limit=1m");
    assert!(
        held[1].starts_with("lost \"5m\" api.unit.limit"),
        "{held:?}"
    );
}

#[test]
fn a_key_is_explained_without_a_project_and_keeps_its_forms() {
    let none = Values::default();
    let key = |key: &str| explain(key, &none).unwrap_or_else(|why| panic!("{key}: {why}"));

    let limit = key("checks.case-limit");
    let both = [".fastgate/fastgate.yaml", "~/.fastgate/fastgate.yaml"];
    assert_eq!(limit.files, both);
    assert_eq!(
        (limit.kind.as_str(), limit.default),
        ("string", Some("30s".into()))
    );
    assert_eq!(limit.flag, Some("--case-limit"));
    assert_eq!(limit.held, None, "no project says what is in force");

    let shared = key("languages.rust.share-builds");
    let allowed: Vec<_> = shared
        .allowed
        .iter()
        .map(|one| one.value.as_str())
        .collect();
    assert_eq!(allowed, ["auto", "true", "false"]);
    let reuse = key("<name>.reuse");
    assert_eq!(reuse.files, [".fastgate/boundaries/<name>.yaml"]);
    for (of, kind) in [
        ("api.lint", "boolean or table"),
        ("api.unit.env", "table of names"),
        ("api.unit.reads", "array of strings"),
        ("skip[0].until", "string"),
        (
            "recipes.types.blocks.all.run",
            "array of strings or array of arrays of strings or tables",
        ),
    ] {
        assert_eq!(key(of).kind, kind, "{of}");
    }
    let test = key("api.test");
    assert_eq!(test.kind, "boolean or table of names");
    assert!(test.keys.is_empty(), "{:?}", test.keys);
    assert!(key("<name>.<test>").keys.contains(&"case-limit".to_owned()));
    // Two unknown words could be anything, and `checks` is no boundary's name.
    for unknown in ["general.tier", "checks.case-limt", "checks.variables.limit"] {
        assert!(explain(unknown, &none).is_err(), "{unknown}");
    }
}

#[test]
fn an_unknown_key_names_the_nearest_one() {
    let project = project();
    let loaded = project.loaded();
    let values = Values::from(&loaded);
    for (key, near) in [
        ("checks.case-limt", "checks.case-limit"),
        ("cheks.limit", "checks"),
        ("apo.limit", "api"),
        ("api.uniit.limit", "api.unit"),
        ("api.unit.limits", "api.unit.limit"),
        ("languages.rsut.build-type", "languages.rust"),
        ("languages.rust.build-typ", "languages.rust.build-type"),
        ("reserve.cpus", "reserve.cpu"),
    ] {
        let fault = explain(key, &values).expect_err(key);
        assert_eq!(fault.code.id, "FG2030", "{key}");
        let text = fault.notes.join("; ");
        assert!(
            text.contains(&format!("did you mean `{near}`?")),
            "{key}: {text}"
        );
    }
    for key in ["target.web.budget", "general.tier", "rule", "", "a..b"] {
        assert!(explain(key, &values).is_err(), "{key}");
    }
}

/// A fault of the loader sends people here, so the key that it names has to be one.
#[test]
fn a_fault_names_a_key_that_can_be_explained() {
    let project = Project::new(&[
        (MAIN, "checks: { limt: 1s, parallel: maybe }\nstrikt: []\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [a]\ncustom: { e2e: { type: test, run: [a], limits: 5m, env: [] } }\n",
        ),
        (
            ".fastgate/recipes/types.yaml",
            "blocks: { all: { runn: [a] } }\n",
        ),
    ]);
    let faults = project.load().expect_err("faults");
    let start = "fastgate config explain ";
    let hints = faults
        .iter()
        .filter_map(|fault| fault.next.as_deref()?.strip_prefix(start));
    let hints: Vec<_> = hints.collect();
    assert!(hints.len() > 2, "{faults:#?}");
    for key in hints {
        explain(key, &Values::default()).unwrap_or_else(|why| panic!("{key}: {why}"));
    }
}

#[test]
fn the_home_alone_answers_for_its_own_keys() {
    let project = project();
    let global = load_global(project.home.path()).expect("the home loads");
    let values = Values::from(&global);
    let cpu = explain("reserve.cpu", &values).expect("a key");
    assert_eq!(cpu.held.expect("a value").value, 4);
    // Which limit holds depends on the project, and there is none.
    let limit = explain("checks.limit", &values).expect("a key");
    assert_eq!(limit.held, None);
}
