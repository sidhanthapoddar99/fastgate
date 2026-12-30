//! An editor and the loader say the same about a file: what one takes, the other takes.

use super::{MAIN, Project};
use fastgate_workspace::config::form::keys::words::Language;
use fastgate_workspace::config::schema::{File, of};
use serde_json::{Value, json};

/// A project with `held` as its file of this kind. JSON is YAML too.
fn project(file: File, held: &Value) -> Project {
    let text = held.to_string();
    let cargo = "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    let mut files = vec![
        ("Cargo.toml", cargo),
        ("src/lib.rs", ""),
        ("lib/more.rs", ""),
        (
            ".fastgate/boundaries/base.yaml",
            "paths: [src/**]\ncustom: { one: { type: check, run: [a] } }\n",
        ),
    ];
    if let Some(name) = file.path().strip_prefix("~/.fastgate/") {
        return Project::new(&files).home(&[(name, &text)]);
    }
    let path = file.path().replace("<name>", "a");
    files.push((&path, &text));
    if file == File::Boundary {
        let services = "services: { db: { run: [serve], refresh: [fill] } }\n";
        files.push((".fastgate/resources/base.yaml", services));
    }
    Project::new(&files)
}

/// Whether the loader has nothing against `held`. An unknown key in the home is a warning alone,
/// because every version on the computer reads that file.
fn loads(file: File, held: &Value) -> Result<(), String> {
    let of_home = matches!(file, File::Home | File::HomeRust);
    let faults = match project(file, held).load() {
        Ok(loaded) if of_home => loaded.warnings,
        Ok(_) => Vec::new(),
        Err(faults) => faults,
    };
    match faults.is_empty() {
        true => Ok(()),
        false => Err(super::texts(&faults).join("; ")),
    }
}

fn fits(file: File, held: &Value) -> Result<(), String> {
    let validator = jsonschema::validator_for(of(file)).expect("a schema");
    let fault = validator.iter_errors(held).next();
    fault.map_or(Ok(()), |fault| {
        Err(format!("{}: {fault}", fault.instance_path()))
    })
}

#[test]
fn the_schema_and_the_loader_take_the_same_values() {
    let mut wrong = Vec::new();
    for (file, good, bad) in samples() {
        let good = good.into_iter().map(|held| (held, true));
        let bad = bad.into_iter().map(|held| (held, false));
        for (held, right) in good.chain(bad) {
            let (loads, fits) = (loads(file, &held), fits(file, &held));
            if (loads.is_ok(), fits.is_ok()) != (right, right) {
                wrong.push(format!(
                    "{} {held} is {}: the loader says {loads:?}, the schema {fits:?}",
                    file.path(),
                    if right { "right" } else { "wrong" },
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(MAIN, File::Project.path());
}

type Samples = (File, Vec<Value>, Vec<Value>);

/// Per kind of file, what is right and what is wrong.
fn samples() -> Vec<Samples> {
    let mut all = vec![
        of_project(),
        of_rust(),
        of_boundary(),
        of_skip(),
        of_home(),
        of_rules(),
    ];
    all.push((
        File::Recipe,
        vec![
            json!({"run": ["just", "types"], "limit": "5m"}),
            json!({"run": [["just", "types"], ["just", "more"]], "reuse": false}),
            json!({"blocks": {"all": {"run": ["make"], "writes": ["out/**"], "reads": []}}}),
        ],
        vec![
            json!({"run": "just types"}),
            json!({"run": ["make"], "limit": "0s"}),
            json!({"blocks": {"all": {"runs": ["make"]}}}),
            json!({"blocks": []}),
        ],
    ));
    all.push((
        File::Resource,
        vec![json!({"services": {"db": {"run": ["serve", 1], "limit": "5m"}}})],
        vec![
            json!({"services": {"db": {"run": ["serve"], "limit": 0}}}),
            json!({"services": {"db": {"start": ["serve"]}}}),
        ],
    ));
    all.push((
        File::HomeRust,
        vec![json!({"target-dir": "/var/cargo", "share-builds": true})],
        vec![json!({"build-type": "release"})],
    ));
    all
}

fn of_rules() -> Samples {
    let folder = |fields: Value| {
        let mut rule = json!({"why": "one layout", "folder": "src/"});
        rule.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        json!({"layout": rule})
    };
    let each = |source: Value, need: &str| json!({"files": {"why": "keep files together", "for-each": source, "needs": [need]}});
    (
        File::Rules,
        vec![
            folder(json!({"holds-only": ["api/"]})),
            folder(json!({"holds-never": ["tmp/"], "level": "hint"})),
            each(json!({"file": "apps/**/Cargo.toml"}), "./clippy.toml"),
            json!({"guide": {
                "why": "each item needs a guide",
                "level": "fail",
                "for-each": {"file": "items/*.json", "value": "id", "reads": "<item>"},
                "needs": ["docs/<item>.md", "./<item>.json"]
            }}),
        ],
        vec![
            folder(json!({"holds-never": []})),
            folder(json!({"holds-only": ["api/"], "holds-never": ["tmp/"]})),
            folder(json!({"needs": ["docs/"]})),
            folder(json!({"holds-only": ["api/"], "level": "off"})),
            folder(json!({"holds-only": ["api/"], "level": "warn"})),
            folder(json!({"holds-only": ["./local"]})),
            each(json!({"file": "a.json", "value": "id"}), "b"),
            each(json!({"file": "a.json", "reads": "<id>"}), "b"),
            each(json!({"file": "a.json"}), "../other"),
            each(json!({"file": "a.json"}), "./sub/../../other"),
            each(json!({"file": "./a.json"}), "b"),
            json!({"word": {"why": "x", "files": "src/**", "never-says": ["debug"]}}),
            json!({"use": {"why": "x", "files": "src/**", "never-uses": "db/**"}}),
        ],
    )
}

fn of_project() -> Samples {
    let variables = |held: Value| json!({"checks": {"variables": held}});
    let checks = |key: &str, held: Value| json!({"checks": {key: held}});
    (
        File::Project,
        vec![
            json!({}),
            json!({"checks": {"limit": "1h30m", "case-limit": "500ms", "parallel": false}}),
            checks("env", json!({"PORT": 8080, "DEBUG": true, "NAME": "shop"})),
            variables(json!({"mode": "strict", "keep": ["APP_TOKEN"]})),
            variables(json!({"mode": "inherit", "remove": ["XDG_SESSION_ID"]})),
            json!({"min-version": "0.5.0"}),
            json!({"gate": {"without": ["lint", "typecheck"]}}),
        ],
        vec![
            checks("limit", json!("0s")),
            checks("limit", json!(30)),
            checks("case-limit", json!("1s1s")),
            checks("budget", json!("30s")),
            checks("parallel", json!("maybe")),
            variables(json!({"mode": "session"})),
            variables(json!({"mode": "strict", "keep": ["APP_*"]})),
            variables(json!({"remove": ["PATH"]})),
            json!({"min-version": 0.9}),
            json!({"gate": {"without": ["api.slow"]}}),
            json!({"inspect": {}}),
            json!({"boundary": {}}),
        ],
    )
}

fn of_rust() -> Samples {
    let profile = |key: &str, held: Value| json!({"profile": {key: held}});
    (
        File::Language(Language::Rust),
        vec![
            json!({"share-builds": "auto"}),
            json!({"share-builds": false, "build-type": "release"}),
            profile("opt-level", json!("z")),
            profile("debug", json!("line-tables-only")),
            profile("incremental", json!("project")),
            json!({"lint": false}),
            json!({"lint": {"flags": ["--all-features"]}}),
        ],
        vec![
            json!({"share-builds": "on"}),
            profile("opt-level", json!(4)),
            profile("debug", json!("some")),
            profile("incremental", json!(1)),
            json!({"lint": {"flag": ["--all-features"]}}),
            json!({"tools": {"lint": "clippy"}}),
        ],
    )
}

fn of_boundary() -> Samples {
    let with = |key: &str, held: Value| {
        let mut file = json!({"paths": ["lib/**"], "language": "rust"});
        file[key] = held;
        file
    };
    let unit = |key: &str, held: Value| with("test", json!({"unit": {key: held}}));
    let custom = |held: Value| with("custom", json!({"e2e": held}));
    (
        File::Boundary,
        vec![
            json!({"paths": ["a/**"]}),
            with("limit", json!("5m")),
            with("resources", json!(["base", {"base.db": {"refresh": true}}])),
            unit("ignored", json!("only")),
            unit("env", json!({"PORT": 80})),
            custom(json!({"type": "test", "run": ["a", 1, true]})),
        ],
        vec![
            json!({"language": "rust"}),
            with("reuse", json!("sometimes")),
            with("language", json!("cobol")),
            with("resources", json!([{"base": {"fresh": true}}])),
            unit("ignored", json!("never")),
            unit("request", json!({"PORT": "socket"})),
            custom(json!({"type": "e2e", "run": ["a"]})),
            custom(json!({"type": "test"})),
        ],
    )
}

fn of_skip() -> Samples {
    let one = |until: Value| json!([{"case": "a::b", "reason": "slow", "until": until}]);
    let no_day = json!([{"case": "a::b", "reason": "slow"}]);
    let no_case = json!([{"reason": "slow", "until": "2999-03-01"}]);
    (
        File::Skip,
        vec![json!([])],
        vec![one(json!("soon")), one(json!(2999)), no_day, no_case],
    )
}

fn of_home() -> Samples {
    (
        File::Home,
        vec![
            json!({"reserve": {"cpu": "25%", "memory": "16GiB"}}),
            json!({"reserve": {"cpu": 4}}),
            json!({"check-updates": false}),
            json!({"checks": {"limit": "40m"}}),
        ],
        vec![
            json!({"reserve": {"cpus": 4}}),
            json!({"general": {"check-updates": false}}),
            json!({"run-graph": 1}),
        ],
    )
}
