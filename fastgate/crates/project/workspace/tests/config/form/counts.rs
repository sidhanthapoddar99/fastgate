//! Every key of the config files, and whether another value there ends a pass. A key that is in no
//! row makes the test red, so a new one cannot change a result without anybody deciding it.

mod rows;

use super::Project;
use rows::rows;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;

/// Keys that hold a type with rows of its own.
const HOLDERS: [(&str, &[&str]); 7] = [
    (
        "Boundary",
        &["variables", "lint", "format", "typecheck", "test", "custom"],
    ),
    ("rust", &["lint", "format", "typecheck"]),
    ("python", &["tools", "lint", "format", "typecheck"]),
    ("typescript", &["tools", "lint", "format", "typecheck"]),
    ("javascript", &["tools", "lint", "format"]),
    ("c", &["configure"]),
    ("Checks", &["variables", "path"]),
];

/// The project of `kind`, each config file as a table.
fn files(kind: &str) -> (Vec<(&'static str, String)>, Map<String, Value>) {
    let package = |test: &str| {
        let tools = json!({ test: "1", "oxlint": "1", "oxfmt": "1", "typescript": "1" });
        json!({ "devDependencies": tools }).to_string()
    };
    let cargo = |name: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n"
        )
    };
    let (language, code) = match kind {
        "rust" | "rust each" => (
            "rust",
            vec![
                ("api/Cargo.toml", cargo("api")),
                ("api/src/lib.rs", String::new()),
            ],
        ),
        "python" => (
            "python",
            vec![
                (
                    "api/pyproject.toml",
                    "[project]\ndependencies = [\"pytest\", \"ruff\", \"mypy\"]\n".into(),
                ),
                ("api/test_a.py", String::new()),
            ],
        ),
        "web" => (
            "typescript",
            vec![
                ("api/package.json", package("vitest")),
                ("api/a.test.ts", String::new()),
            ],
        ),
        "bun" => (
            "typescript",
            vec![
                ("api/package.json", package("@types/bun")),
                ("api/a.test.ts", String::new()),
            ],
        ),
        "script" => (
            "javascript",
            vec![
                ("api/package.json", package("vitest")),
                ("api/a.test.js", String::new()),
            ],
        ),
        "script bun" => (
            "javascript",
            vec![
                ("api/package.json", package("@types/bun")),
                ("api/a.test.js", String::new()),
            ],
        ),
        "go" => (
            "go",
            vec![
                ("api/go.mod", "module api\n".into()),
                ("api/a_test.go", String::new()),
            ],
        ),
        "c" => ("c", vec![("api/CMakeLists.txt", String::new())]),
        _ => ("csharp", vec![("api/a.sln", String::new())]),
    };
    let mut code = code;
    code.extend([
        ("more/Cargo.toml", cargo("more")),
        ("more/src/lib.rs", String::new()),
    ]);
    let usual = json!({
        ".fastgate/fastgate.yaml": {},
        ".fastgate/boundaries/api.yaml": {
            "language": language,
            "paths": ["api/**"],
            "test": { "unit": { "env": { "W": "{word}" }, "args": { "word": "a" }, "resources": [{ "data.store": {} }] } },
            "custom": { "own": { "type": "test", "run": ["run", "{word}"], "args": { "word": "a" }, "reads": [] } },
        },
        ".fastgate/boundaries/core.yaml": { "paths": ["core/**"] },
        ".fastgate/recipes/make.yaml": { "run": ["make"], "reads": ["notes"], "writes": ["made/**"] },
        ".fastgate/resources/data.yaml": {
            "services": {
                "store": { "args": { "size": "small" }, "env": { "URL": "here", "MORE": "{size}" }, "run": ["store"], "refresh": { "run": ["fill"] }, "export": ["URL"] },
                "other": { "env": { "FAR": "here" }, "run": ["other"], "export": ["FAR"] },
            },
        },
    });
    let Value::Object(mut usual) = usual else {
        unreachable!("a table");
    };
    if kind == "rust each" {
        let own = &mut usual[".fastgate/boundaries/api.yaml"]["custom"]["own"];
        own["run"] = json!(["run", "{word}", "{file}"]);
        own["each"] = json!(["api/*.rs"]);
    }
    (code, usual)
}

/// A file, the way to a table in it, and the check that shows what stands there.
type Place = (&'static str, &'static [&'static str], &'static str);

/// The table that holds the keys of a type, and the check that shows it.
fn place<'a>(of: &str, files: &'a mut Map<String, Value>) -> (&'a mut Value, &'static str) {
    let (file, path, check): Place = match of {
        "Group" => ("boundaries/api", &["test", "unit"][..], "api.unit"),
        "ResourceOptions" => (
            "boundaries/api",
            &["test", "unit", "resources", "data.store"],
            "api.unit",
        ),
        "Custom" => ("boundaries/api", &["custom", "own"], "api.own"),
        "Boundary" => ("boundaries/api", &[], "every"),
        "Kept" => ("boundaries/api", &["variables"], "api.unit"),
        "Lint" => ("boundaries/api", &["lint"], "lint"),
        "Format" => ("boundaries/api", &["format"], "format"),
        "Typecheck" => ("boundaries/api", &["typecheck"], "typecheck"),
        "More" => ("boundaries/api", &["lint", "also", "arm"], "lint"),
        "Checks" => ("fastgate", &["checks"], "api.unit"),
        "Variables" => ("fastgate", &["checks", "variables"], "api.unit"),
        "SearchPath" => ("fastgate", &["checks", "path"], "api.unit"),
        "Service" => ("resources/data", &["services", "store"], "api.unit"),
        "RefreshSteps" => (
            "resources/data",
            &["services", "store", "refresh"],
            "api.unit",
        ),
        "Configure" => ("languages/c", &["configure"], "every"),
        "Tools" => ("languages", &["tools"], "every"),
        "UntypedTools" => ("languages/javascript", &["tools"], "every"),
        "rust" => ("languages/rust", &[], "every"),
        "python" => ("languages/python", &[], "every"),
        "typescript" => ("languages/typescript", &[], "every"),
        "javascript" => ("languages/javascript", &[], "every"),
        "go" => ("languages/go", &[], "every"),
        "c" => ("languages/c", &[], "every"),
        "csharp" => ("languages/csharp", &[], "every"),
        other => panic!("where is {other}"),
    };
    let language = files[".fastgate/boundaries/api.yaml"]["language"].clone();
    let file = match file {
        "languages" => format!(
            ".fastgate/languages/{}.yaml",
            language.as_str().expect("a word")
        ),
        file => format!(".fastgate/{file}.yaml"),
    };
    let mut at = files.entry(file).or_insert_with(|| json!({}));
    for step in path {
        at = match at {
            Value::Array(items) => &mut items[0][*step],
            table => &mut table[*step],
        };
        if at.is_null() {
            *at = json!({});
        }
    }
    (at, check)
}

/// What the passes of the checks count, by their names.
type Counted = Vec<(String, String)>;

fn counted(
    code: &[(&str, String)],
    files: &Map<String, Value>,
    check: &str,
) -> Result<Counted, String> {
    let texts: Vec<_> = files
        .iter()
        .map(|(file, table)| (file.as_str(), table.to_string()))
        .collect();
    let all = code.iter().chain(&texts);
    let all: Vec<(&str, &str)> = all.map(|(file, text)| (*file, text.as_str())).collect();
    let project = Project::new(&all);
    let loaded = project
        .load()
        .map_err(|faults| super::texts(&faults).join("\n"))?;
    let own = loaded.checks_for(check, Some("api"));
    let names = loaded.project.target.keys().map(String::as_str);
    let names = names.filter(|name| check == "every" || *name == check || own.contains(name));
    Ok(names
        .map(|name| (name.to_owned(), loaded.counted(name).expect("it counts")))
        .collect())
}

#[test]
fn each_key_ends_a_pass_or_never_does() {
    let mut wrong = Vec::new();
    for (of, kind, key, value, ends) in rows() {
        let (code, mut files) = files(kind);
        let what = format!("{of}.{key}");
        // The table is there before too, so only the key is new.
        let check = place(of, &mut files).1;
        let before = counted(&code, &files, check);
        if !before.as_ref().is_ok_and(|before| !before.is_empty()) {
            wrong.push(format!("{what} has no check: {before:?}"));
        }
        let table = place(of, &mut files).0;
        if value.is_null() {
            let own = files
                .get_mut(".fastgate/boundaries/api.yaml")
                .and_then(Value::as_object_mut);
            let own = own.expect("the boundary");
            own.retain(|key, _| key == "paths" || key == "custom");
        } else {
            table[key] = value;
        }
        let now = counted(&code, &files, check);
        if now.is_err() || (now != before) != ends {
            wrong.push(format!("{what}: {:?}", now.err()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The keys come from the written schemas, which another test holds to the types.
#[test]
fn every_key_of_the_config_files_has_its_row() {
    let schemas = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas");
    let read = |name: &str| -> Value {
        let text = std::fs::read_to_string(schemas.join(format!("fastgate.{name}schema.json")));
        serde_json::from_str(&text.expect("a schema")).expect("JSON")
    };
    let keys = |schema: &Value| -> BTreeSet<String> {
        let keys = schema["properties"].as_object().expect("keys");
        keys.keys().cloned().collect()
    };
    let mut all = vec![("Boundary", keys(&read("boundary.")))];
    for (file, types) in [
        (
            "boundary.",
            &[
                "Group",
                "ResourceOptions",
                "Custom",
                "Kept",
                "Lint",
                "Format",
                "Typecheck",
                "More",
            ][..],
        ),
        ("", &["Checks", "Variables", "SearchPath"]),
        ("resource.", &["Service", "RefreshSteps"]),
        ("language-python.", &["Tools"]),
        ("language-javascript.", &["UntypedTools"]),
        ("language-c.", &["Configure"]),
    ] {
        let schema = read(file);
        all.extend(
            types
                .iter()
                .map(|name| (*name, keys(&schema["$defs"][*name]))),
        );
    }
    for name in [
        "rust",
        "python",
        "typescript",
        "javascript",
        "go",
        "c",
        "csharp",
    ] {
        all.push((name, keys(&read(&format!("language-{name}.")))));
    }
    let rows = rows();
    let mut missing = Vec::new();
    for (of, keys) in &all {
        let held = HOLDERS
            .iter()
            .filter(|(name, _)| name == of)
            .flat_map(|(_, keys)| *keys);
        let held: BTreeSet<&str> = held.copied().collect();
        let known: BTreeSet<&str> = rows
            .iter()
            .filter(|row| row.0 == *of)
            .map(|row| row.2)
            .collect();
        let open = keys
            .iter()
            .filter(|key| !held.contains(key.as_str()) && !known.contains(key.as_str()));
        missing.extend(open.map(|key| format!("{of}.{key}")));
    }
    assert!(
        missing.is_empty(),
        "say of each whether it counts: {missing:?}"
    );
}
