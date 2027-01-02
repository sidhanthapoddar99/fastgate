//! Code that no tool looks at although nobody wrote so: `fastgate check` names what is missing for
//! each boundary, and the gate names the code. What a person turned off is on purpose, and only
//! then a text may say so.

use crate::common::{Sample, code, commit, document, kinds::error, stdout};
use serde_json::{Value, json};

const MAIN: &str = ".fastgate/fastgate.yaml";
const API: &str = ".fastgate/boundaries/api.yaml";
const WEB: &str = ".fastgate/boundaries/web.yaml";
const LINE: &str = "no tool in the project: ";

/// A Python boundary that has ruff and mypy, and beside it a TypeScript one that has no tool.
fn project(files: &[(&str, &str)]) -> Sample {
    let sample = Sample::with_config(&[]);
    let usual = [
        (MAIN, ""),
        (API, "paths: [api/**]\nlanguage: python\ntest: false\n"),
        (WEB, &web("")),
        ("api/pyproject.toml", "[tool.ruff]\n[tool.mypy]\n"),
        ("api/app.py", "a = 1\n"),
        ("web/package.json", "{ \"name\": \"web\" }\n"),
        ("web/src/a.ts", "export const a = 1;\n"),
        ("web/logo.svg", "<svg/>\n"),
    ];
    for (file, text) in usual.iter().chain(files) {
        sample.write(file, text);
    }
    commit(sample.dir.path(), "the config");
    sample
}

fn web(more: &str) -> String {
    let test = "custom:\n  ui: { type: test, run: [cat, web/package.json], reads: [] }\n";
    format!("paths: [web/**]\nlanguage: typescript\ntest: false\n{test}{more}")
}

fn told(sample: &Sample, args: &[&str]) -> (Value, i32) {
    let mut command = sample.kept_command();
    document(
        &command
            .args(args)
            .arg("--json")
            .output()
            .expect("fastgate starts"),
    )
}

/// What a person reads, whose exit code has to be 0.
fn said(sample: &Sample, args: &[&str]) -> String {
    let out = sample
        .kept_command()
        .args(args)
        .output()
        .expect("fastgate starts");
    let text = stdout(&out);
    assert_eq!(
        code(&out),
        0,
        "{args:?}: {text}{}",
        crate::common::stderr(&out)
    );
    text
}

/// The hints of `fastgate check` on a check that a boundary doesn't have.
fn hints(sample: &Sample) -> Vec<String> {
    let (doc, exit) = told(sample, &["check"]);
    assert_eq!(exit, 0, "{doc}");
    let hints = doc["hints"].as_array().cloned().unwrap_or_default();
    let hints = hints.iter().filter_map(Value::as_str);
    let own = hints.filter(|hint| hint.contains(" has no ") && hint.contains("or write `"));
    own.map(str::to_owned).collect()
}

#[test]
fn check_names_each_check_that_a_boundary_does_not_have() {
    let go = "paths: [svc/**]\nlanguage: go\ntest: false\n";
    let sample = project(&[
        (".fastgate/boundaries/svc.yaml", go),
        ("svc/a.go", "package svc\n"),
    ]);
    let own = |boundary: &str, what: &str, word: &str| {
        format!(
            "`{boundary}` has no {what}un your own tool with `custom`, or write `{word}: false` in \
             `.fastgate/boundaries/{boundary}.yaml`"
        )
    };
    let web = |what: &str, tools: &str, add: &str, word: &str| {
        let what = format!("{what}: the project has no {tools}. Add {add}, r");
        own("web", &what, word)
    };
    let svc = |what: &str, word: &str| {
        own(
            "svc",
            &format!("{what}: fastgate has none for Go yet. R"),
            word,
        )
    };
    assert_eq!(
        hints(&sample),
        [
            svc("lint", "lint"),
            svc("type check", "typecheck"),
            web("lint", "oxlint", "it", "lint"),
            web("format check", "oxfmt", "it", "format"),
            web(
                "type check",
                "typescript or @typescript/native",
                "one",
                "typecheck"
            ),
        ]
    );
    let text = said(&sample, &["check"]);
    assert!(
        text.starts_with("config read: 3 boundaries, 3 checks, from "),
        "{text}"
    );
}

#[test]
fn a_gate_explains_why_typescript_cannot_find_a_project_to_check() {
    let sample = project(&[
        ("api/pyproject.toml", "[project]\nname = \"api\"\n"),
        (
            "web/package.json",
            r#"{"devDependencies":{"typescript":"5"}}"#,
        ),
        ("web/src/tsconfig.json", "{}"),
    ]);
    let why = "no tsconfig.json";
    let hints = hints(&sample);
    assert!(hints.iter().any(|hint| hint.contains(why)), "{hints:?}");
    let text = said(&sample, &["run"]);
    assert!(text.contains("typecheck") && text.contains(why), "{text}");
    let (doc, exit) = told(&sample, &["run"]);
    assert_eq!(exit, 0, "{doc}");
    assert!(doc["without_tool"]["line"].as_str().unwrap().contains(why));

    sample.write("web/src/a.ts", "export const a = 2;\n");
    let (doc, exit) = told(&sample, &["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(error(&doc)["code"], "FG9014", "{doc}");
    assert!(error(&doc).to_string().contains(why), "{doc}");

    sample.write(WEB, &web("typecheck: true\n"));
    sample.write(
        ".fastgate/languages/typescript.yaml",
        "tools: { typecheck: { name: tsc, run: [sh, ./tsc] } }\n",
    );
    sample.write(
        "web/tsc",
        "if [ \"$1\" = --version ]; then echo 'Version 7.0.2'; exit 0; fi\n\
         echo 'compiler help'\nexit 1\n",
    );
    let (doc, exit) = told(&sample, &["run", "web.typecheck"]);
    assert_eq!(exit, 3, "{doc}");
    assert!(doc.to_string().contains("compiler help"), "{doc}");
}

#[test]
fn a_lone_typecheck_explains_a_missing_project_even_when_init_turned_it_off() {
    let sample = project(&[
        (MAIN, "gate: { without: [lint, typecheck] }\n"),
        (
            API,
            "paths: [api/**]\nlanguage: python\ntest: false\nlint: false\ntypecheck: false\n",
        ),
        (WEB, &web("typecheck: false\n")),
        (
            "web/package.json",
            r#"{"devDependencies":{"typescript":"5"}}"#,
        ),
    ]);
    let (doc, exit) = told(&sample, &["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(error(&doc)["code"], "FG9014");
    assert!(
        error(&doc)
            .to_string()
            .contains("no tsconfig.json here or above"),
        "{doc}"
    );
    sample.write("tsconfig.json", "{}");
    let (doc, exit) = told(&sample, &["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(exit, 3, "{doc}");
    assert!(!doc.to_string().contains("no tsconfig.json"), "{doc}");
}

#[test]
fn check_is_silent_about_what_a_person_turned_off_or_does_with_a_tool_of_their_own() {
    let off = web("lint: false\nformat: false\ntypecheck: false\n");
    assert_eq!(hints(&project(&[(WEB, &off)])), [""; 0]);

    let own = web("  l: { type: lint, run: [cat, web/logo.svg] }\nformat: false\n");
    let left = hints(&project(&[(WEB, &own)]));
    assert!(
        left.len() == 1 && left[0].starts_with("`web` has no type check"),
        "{left:?}"
    );

    let without = "gate: { without: [lint, typecheck] }\n";
    let alone = "paths: [api/**]\nlanguage: python\ntest: false\nlint: false\ntypecheck: false\n";
    assert_eq!(hints(&project(&[(MAIN, without), (API, alone)])), [""; 0]);
}

/// The path is wrong, and nobody wrote an `except`.
#[test]
fn a_path_without_a_file_has_one_warning_where_the_boundary_has_no_check() {
    let gone = "paths: [gone/**]\nlanguage: typescript\ntest: false\n";
    let sample = project(&[(".fastgate/boundaries/gone.yaml", gone)]);
    let (doc, exit) = told(&sample, &["check"]);
    assert_eq!(exit, 0, "{doc}");
    let said = doc["diagnostics"].as_array().expect("a list").iter();
    let said: Vec<_> = said
        .filter(|one| one.to_string().contains("no tracked file"))
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(!said[0].to_string().contains("except"), "{said:?}");
}

/// The gate goes on, as `fastgate check` told, and says which code nobody looked at. Nothing says
/// that this is on purpose.
#[test]
fn a_gate_names_the_changed_code_that_no_tool_looked_at() {
    let sample = project(&[]);
    sample.write("web/logo.svg", "<svg>2</svg>\n");
    let text = said(&sample, &["run", "--delta", "HEAD"]);
    assert!(!text.contains(LINE), "a picture is no code: {text}");

    sample.write("web/src/a.ts", "export const a = ;\n");
    let text = said(&sample, &["run", "--delta", "HEAD"]);
    let line = format!("{LINE}lint of web; format of web; typecheck of web\n");
    assert_eq!(text.matches(&line).count(), 1, "{text}");
    for word in ["intentionally", "gate.without"] {
        assert!(!text.contains(word), "{word}: {text}");
    }
    let (doc, _) = told(&sample, &["run", "--delta", "HEAD"]);
    let all_three =
        ["lint", "format", "typecheck"].map(|check| json!({"check": check, "boundary": "web"}));
    let told = json!({"checks": all_three, "line": line.trim_end()});
    assert_eq!(doc["without_tool"], told, "{doc:#}");
    // Not every computer has ruff and mypy, which `api` needs now, so the exit says nothing here.
    let all = sample.kept_command().args(["run"]).output();
    let text = stdout(&all.expect("fastgate starts"));
    assert_eq!(text.matches(&line).count(), 1, "{text}");
}

/// No boundary has a check then, and the gate has nothing to pick on the two rungs.
#[test]
fn a_gate_of_a_project_without_any_tool_names_all_of_its_code() {
    let plain = ("api/pyproject.toml", "[project]\nname = \"api\"\n");
    let sample = project(&[plain]);
    let text = said(&sample, &["run"]);
    let line = format!("{LINE}lint of api, web; format of web; typecheck of api, web\n");
    assert!(text.contains(&line), "{text}");
    assert!(text.contains("fastgate run: green"), "{text}");

    sample.write("web/src/a.ts", "export const a = 2;\n");
    let text = said(&sample, &["run", "--delta", "HEAD"]);
    assert!(
        text.contains(&format!(
            "{LINE}lint of web; format of web; typecheck of web\n"
        )),
        "{text}"
    );
}

#[test]
fn a_gate_says_that_code_is_unchecked_on_purpose_only_where_a_person_wrote_it() {
    let off = web("lint: false\nformat: false\ntypecheck: false\n");
    let sample = project(&[(WEB, &off)]);
    sample.write("web/src/a.ts", "export const a = 2;\n");
    let text = said(&sample, &["run", "--delta", "HEAD"]);
    for rung in ["lint", "typecheck"] {
        let line = format!("{rung} · intentionally unchecked 1 (web/src/a.ts via web/**)");
        assert!(text.contains(&line), "{line}: {text}");
    }
    assert!(!text.contains(LINE), "{text}");

    let alone = "paths: [api/**]\nlanguage: python\ntest: false\nlint: false\ntypecheck: false\n";
    let without = "gate: { without: [lint, typecheck] }\n";
    for (main, why) in [
        ("", "no boundary has it"),
        (without, "`gate.without` leaves it out"),
    ] {
        let sample = project(&[(MAIN, main), (API, alone), (WEB, &off)]);
        let text = said(&sample, &["run"]);
        assert!(text.contains("fastgate run: green"), "{text}");
        let lines: Vec<_> = text.lines().collect();
        for kind in ["lint: no work", "types: no work"] {
            let mut pairs = lines.windows(2);
            let said = pairs.any(|pair| pair[0].starts_with(kind) && pair[1].trim() == why);
            assert!(said, "{kind}, {why}: {text}");
        }
    }
}

/// The command looked at the code, so the gate has nothing to say of it.
#[test]
fn a_gate_is_silent_where_a_command_of_the_project_does_the_check() {
    let own = "  l: { type: lint, run: [cat, web/src/a.ts] }\n  f: { type: format, run: [cat, web/src/a.ts] }\n  t: { type: typecheck, run: [cat, web/src/a.ts] }\n";
    let sample = project(&[(WEB, &web(own))]);
    sample.write("web/src/a.ts", "export const a = 2;\n");
    let text = said(&sample, &["run", "--delta", "HEAD"]);
    for word in [LINE, "intentionally", "without lint", "without typecheck"] {
        assert!(!text.contains(word), "{word}: {text}");
    }

    // Without the format command, the gate names the missing format tool alone.
    let no_fmt = "  l: { type: lint, run: [cat, web/src/a.ts] }\n  t: { type: typecheck, run: [cat, web/src/a.ts] }\n";
    let sample = project(&[(WEB, &web(no_fmt))]);
    sample.write("web/src/a.ts", "export const a = 2;\n");
    let text = said(&sample, &["run", "--delta", "HEAD"]);
    assert!(text.contains(&format!("{LINE}format of web\n")), "{text}");
}

/// The second boundary only starts the browser tests, and says nothing of a lint.
#[test]
fn a_boundary_without_a_language_does_not_hide_what_is_missing() {
    let browser = "paths: [web/e2e/**]\ncustom:\n  e2e: { type: test, run: [cat, web/e2e/a.ts] }\n";
    let sample = project(&[
        (".fastgate/boundaries/browser.yaml", browser),
        ("web/e2e/a.ts", "export const a = 1;\n"),
    ]);
    sample.write("web/e2e/a.ts", "export const a = 2;\n");
    let text = said(&sample, &["run", "--delta", "HEAD"]);
    let line = format!("{LINE}lint of web; format of web; typecheck of web\n");
    assert!(text.contains(&line), "{text}");
    assert!(!text.contains("intentionally"), "{text}");
}

#[test]
fn a_lone_lint_names_the_code_that_it_did_not_look_at() {
    let sample = project(&[]);
    sample.write("web/src/a.ts", "export const a = 2;\n");
    let text = said(&sample, &["run", "--only", "lint", "--delta", "HEAD"]);
    assert!(
        text.contains(&format!("{LINE}lint of web; format of web\n")),
        "{text}"
    );
    let (doc, _) = told(&sample, &["run", "--only", "types", "--delta", "HEAD"]);
    assert_eq!(
        doc["without_tool"]["checks"],
        json!([{"check": "typecheck", "boundary": "web"}]),
        "{doc:#}"
    );
}

#[test]
fn why_names_the_edit_that_selected_a_lint_or_type_check() {
    let sample = project(&[]);
    sample.write("api/app.py", "a = 2\n");
    for group in ["api.lint", "api.typecheck"] {
        let args = ["why", group, "--changed", "HEAD"];
        let text = said(&sample, &args);
        assert!(text.contains("api/app.py"), "{group}: {text}");
        let (doc, exit) = told(&sample, &args);
        assert_eq!(exit, 0, "{doc}");
        let reasons = &doc["explanation"]["selection"]["reasons"];
        assert_eq!(reasons[0]["path"], "api/app.py", "{doc}");
    }
}
