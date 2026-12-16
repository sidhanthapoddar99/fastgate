use super::{Sample, project, run};

const TABLE: &str = ".fastgate/reads.toml";
const TEST: &str = "import { expect, test } from 'bun:test';\nimport { value } from './api';\ntest('value', () => expect(value).toBe(1));\n";

fn bun(test: &str, table: &str) -> Sample {
    project(
        "bun",
        "",
        &[
            ("value.test.ts", test),
            ("api.ts", "export { value } from './value';"),
            ("value.ts", "export const value = 1;"),
            ("unused.ts", "export const unused = true;"),
            ("data/value.txt", "1"),
            ("data/extra.txt", "old"),
            ("notes.md", "notes"),
            (TABLE, table),
        ],
    )
}

#[track_caller]
fn state(sample: &Sample, state: &str) {
    let (exit, .., doc) = run(sample, &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc}");
}

#[test]
#[ignore = "requires bun"]
fn a_promised_target_counts_imports_names_and_its_own_and_shared_reads() {
    let sample = bun(TEST, "[web]\nweb = ['data/**']\n'*' = ['shared.txt']\n");
    sample.write("shared.txt", "one");
    state(&sample, "fresh");
    sample.write("notes.md", "new notes");
    sample.write("unused.ts", "export const unused = false;");
    state(&sample, "reused");
    for path in ["new.md", "data/extra.txt", "shared.txt", "package.json"] {
        sample.write(path, "{}");
        state(&sample, "fresh");
    }
    sample.write("value.ts", "export const value = 2;");
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc}");
    assert!(doc["targets"][0]["reused"].is_null(), "{doc}");
}

#[test]
#[ignore = "requires bun"]
fn a_dynamic_import_or_data_read_keeps_the_whole_checkout() {
    for body in [
        "const path = './value'; expect((await import(path)).value).toBe(1)",
        "const path = './value'; expect(require(path).value).toBe(1)",
        "expect(await Bun.file('data/value.txt').text()).toBe('1')",
    ] {
        let test = format!(
            "import {{ test, expect }} from 'bun:test';\ntest('reads', async () => {{ {body} }});"
        );
        let sample = bun(&test, "[web]\n'*' = []\n");
        state(&sample, "fresh");
        state(&sample, "reused");
        sample.write("notes.md", "other");
        state(&sample, "fresh");
        sample.write("value.ts", "export const value = 2;");
        sample.write("data/value.txt", "2");
        assert_eq!(run(&sample, &[]).0, 1, "{body}");
    }
}

#[test]
#[ignore = "requires bun"]
fn missing_promises_wildcards_setup_and_links_stay_broad() {
    for (table, extra) in [
        ("[web]\nother=[]", None),
        ("[web]", None),
        ("[web]\nweb=[]\n'*'=['**']", None),
        (
            "[web]\nweb=[]",
            Some(("bunfig.toml", "[test]\npreload=['./init.ts']")),
        ),
        (
            "[web]\nweb=[]",
            Some((".gitignore", "node_modules\ninit.ts\n")),
        ),
        ("[web]\nweb=[]", Some(("link", ""))),
    ] {
        let sample = bun(TEST, table);
        sample.write("init.ts", "export {};");
        if let Some((path, body)) = extra {
            if path == "link" {
                std::os::unix::fs::symlink("value.ts", sample.dir.path().join(path)).unwrap();
            } else {
                sample.write(path, body);
            }
        }
        state(&sample, "fresh");
        state(&sample, "reused");
        sample.write("notes.md", "other");
        state(&sample, "fresh");
    }
}

fn node(runner: &str, modules: &str, import: &str) {
    let test = format!(
        "{import}const value = require('./value');\ntest('example', () => expect(value).toBe(1));"
    );
    let sample = project(
        runner,
        modules,
        &[
            (
                "package.json",
                r#"{"devDependencies":{"vitest":"*","jest":"*"}}"#,
            ),
            ("example.test.js", &test),
            ("value.js", "module.exports = 1;"),
            ("notes.md", "old"),
            (TABLE, "[web]\n'*'=[]"),
        ],
    );
    state(&sample, "fresh");
    sample.write("notes.md", "new");
    state(&sample, "reused");
    sample.write("value.js", "module.exports = 2;");
    assert_eq!(run(&sample, &[]).0, 1);
}

#[test]
#[ignore = "requires node and FG_WEB_JEST"]
fn jest_uses_the_web_promise() {
    node("jest", "FG_WEB_JEST", "");
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST"]
fn vitest_uses_the_web_promise() {
    node(
        "vitest",
        "FG_WEB_VITEST",
        "import { test, expect } from 'vitest';\n",
    );
}

#[test]
#[ignore = "requires bun"]
fn a_table_edit_takes_effect_and_only_the_matching_target_can_narrow() {
    let sample = bun(TEST, "[web]\nweb = []\n");
    state(&sample, "fresh");
    sample.write("notes.md", "other");
    state(&sample, "reused");
    sample.write(TABLE, "[web]\nweb = ['notes.md']\n");
    state(&sample, "fresh");
    sample.write("notes.md", "now an input");
    state(&sample, "fresh");
    sample.write(TABLE, "[web]\nother = []\n");
    state(&sample, "fresh");
    sample.write("notes.md", "not covered");
    state(&sample, "fresh");
}

#[test]
#[ignore = "requires node and FG_WEB_JEST"]
fn jest_global_can_load_a_computed_name() {
    let sample = project(
        "jest",
        "FG_WEB_JEST",
        &[
            (
                "a.test.js",
                "const { load } = require('./helper');\ntest('m', () => expect(typeof load('dep').ok).toBe('function'));",
            ),
            (
                "helper.js",
                "exports.load = n => jest.createMockFromModule('./' + n);",
            ),
            ("dep.js", "exports.ok = () => true;"),
            (TABLE, "[web]\nweb=[]"),
        ],
    );
    state(&sample, "fresh");
    state(&sample, "reused");
    sample.write("dep.js", "exports.no = () => true;");
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc}");
}

#[test]
#[ignore = "requires bun"]
fn custom_ts_project_and_working_directory_keep_the_web_key_broad() {
    for option in ["env = { TS_NODE_PROJECT = 'custom.json' }", "cwd = 'app'"] {
        let sample = bun(TEST, "[web]\nweb=[]");
        sample.write(
            "fastgate.toml",
            &crate::common::bounded(format!("[target.web]\nrunner='bun'\n{option}\n")),
        );
        sample.write(
            "app/test.test.ts",
            "import { test } from 'bun:test';\ntest('ok', () => {});",
        );
        state(&sample, "fresh");
        sample.write("notes.md", "other");
        state(&sample, "fresh");
    }
}

#[test]
#[ignore = "requires bun"]
fn ancestor_settings_veto_web_narrowing() {
    for name in [
        "package.json",
        "tsconfig.json",
        "bunfig.toml",
        "vitest.config.ts",
        ".babelrc",
    ] {
        let parent = tempfile::tempdir().unwrap();
        let sample = Sample::on_disk_at(parent.path());
        let contents = if name.ends_with("json") { "{}" } else { "" };
        std::fs::write(parent.path().join(name), contents).unwrap();
        sample.write(
            "fastgate.toml",
            &crate::common::bounded("[target.web]\nrunner='bun'\n"),
        );
        sample.write(
            "x.test.ts",
            "import { test } from 'bun:test';\ntest('ok', () => {});",
        );
        sample.write(TABLE, "[web]\nweb=[]");
        sample.write("notes.md", "one");
        state(&sample, "fresh");
        state(&sample, "reused");
        sample.write("notes.md", "two");
        state(&sample, "fresh");
    }
}
