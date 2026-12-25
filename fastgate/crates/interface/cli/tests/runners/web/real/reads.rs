//! Which files the pass of a web check counts: every listed file of its boundary, whatever the test
//! imports, and what `reads` names. A project that wants fewer splits the boundary. A tracked doc that
//! no `reads` names is left out.

use super::{ALL, Sample, boundary, configure, project, run};
use crate::common::commit;

/// A tracked file that nothing imports and no doc rule leaves out.
const PROBE: &str = "notes.dat";
/// The TypeScript and the package manifest and nothing else, so `data/`, `shared.txt` and the probe
/// lie outside.
const CODE: &str = "'*.ts', package.json";
const TEST: &str = "import { expect, test } from 'bun:test';\nimport { value } from './api';\ntest('value', () => expect(value).toBe(1));\n";

fn bun(test: &str) -> Sample {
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
            (PROBE, "notes"),
        ],
    )
}

#[track_caller]
fn state(sample: &Sample, state: &str) {
    let (exit, .., doc) = run(sample, &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc}");
}

/// The check runs again because a file that its key holds changed.
#[track_caller]
fn reruns(sample: &Sample) {
    let (exit, .., doc) = run(sample, &[]);
    assert_eq!(exit, 0, "{doc}");
    let cache = &doc["targets"][0]["cache"];
    assert_eq!(cache["state"], "fresh", "{doc}");
    let changed = cache["changed"].as_array();
    assert!(
        changed.is_some_and(|all| all.iter().any(|kind| kind == "files")),
        "{doc}"
    );
}

/// Commits a new config, and runs the check fresh once and reused once.
#[track_caller]
fn configured(sample: &Sample, paths: &str, groups: &str) {
    sample.config(&[("boundaries/app.yaml", &boundary(paths, groups))]);
    commit(sample.dir.path(), "another config");
    state(sample, "fresh");
    state(sample, "reused");
}

/// What the key of a check whose boundary holds the whole checkout counts: the doc alone reuses, the
/// file that nothing imports runs it again, and the doc runs it again once `reads` name it.
#[track_caller]
fn the_boundary_counts(sample: &Sample) {
    sample.write("notes.md", "an edited doc");
    state(sample, "reused");
    sample.write(PROBE, "an edited file");
    reruns(sample);
    state(sample, "reused");
    configured(sample, ALL, "  web: { tool: bun, reads: [notes.md] }\n");
    sample.write("notes.md", "a named doc");
    reruns(sample);
}

/// `reads` add to a boundary that does not hold the files, and the boundary decides the rest: a file
/// in it that nothing imports counts, and a file outside it that no `reads` names does not.
#[test]
#[ignore = "requires bun"]
fn reads_add_to_the_files_of_the_boundary() {
    let sample = bun(TEST);
    sample.write("shared.txt", "one");
    let web = "  web: { tool: bun, reads: [data/**, shared.txt] }\n";
    configured(&sample, CODE, web);
    sample.write("notes.md", "new notes");
    sample.write(PROBE, "outside the boundary");
    state(&sample, "reused");
    sample.write("unused.ts", "export const unused = false;");
    reruns(&sample);
    state(&sample, "reused");
    // A file that Git does not track yet counts as one of the boundary's files, because the look
    // lists untracked files beside the tracked ones.
    sample.write("new.ts", "export const fresh = 1;");
    reruns(&sample);
    state(&sample, "reused");
    let failing =
        "import { expect, test } from 'bun:test';\ntest('new', () => expect(1).toBe(2));\n";
    sample.write("new.test.ts", failing);
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    std::fs::remove_file(sample.dir.path().join("new.test.ts")).expect("remove the new test");
    state(&sample, "reused");
    for path in ["data/extra.txt", "shared.txt", "package.json"] {
        sample.write(path, "{}");
        reruns(&sample);
        state(&sample, "reused");
    }
    sample.write("value.ts", "export const value = 2;");
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc}");
    assert!(doc["targets"][0]["reused"].is_null(), "{doc}");
}

#[test]
#[ignore = "requires bun"]
fn a_dynamic_import_or_data_read_counts_the_whole_boundary() {
    for body in [
        "const path = './value'; expect((await import(path)).value).toBe(1)",
        "const path = './value'; expect(require(path).value).toBe(1)",
        "expect(await Bun.file('data/value.txt').text()).toBe('1')",
    ] {
        let test = format!(
            "import {{ test, expect }} from 'bun:test';\ntest('reads', async () => {{ {body} }});"
        );
        let sample = bun(&test);
        state(&sample, "fresh");
        state(&sample, "reused");
        the_boundary_counts(&sample);
        sample.write("value.ts", "export const value = 2;");
        sample.write("data/value.txt", "2");
        assert_eq!(run(&sample, &[]).0, 1, "{body}");
    }
}

#[test]
#[ignore = "requires bun"]
fn setup_files_and_links_count_the_whole_boundary() {
    for extra in [
        None,
        Some(("bunfig.toml", "[test]\npreload=['./init.ts']")),
        Some((".gitignore", "node_modules\ninit.ts\n")),
        Some(("link", "")),
    ] {
        let sample = bun(TEST);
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
        the_boundary_counts(&sample);
    }
}

fn node(tool: &str, modules: &str, import: &str) {
    let test = format!(
        "{import}const value = require('./value');\ntest('example', () => expect(value).toBe(1));"
    );
    let sample = project(
        tool,
        modules,
        &[
            (
                "package.json",
                r#"{"devDependencies":{"vitest":"*","jest":"*"}}"#,
            ),
            ("example.test.js", &test),
            ("value.js", "module.exports = 1;"),
            ("notes.md", "old"),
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
fn a_doc_keeps_a_pass_of_jest() {
    node("jest", "FG_WEB_JEST", "");
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST"]
fn a_doc_keeps_a_pass_of_vitest() {
    node(
        "vitest",
        "FG_WEB_VITEST",
        "import { test, expect } from 'vitest';\n",
    );
}

/// What another group of the boundary reads does not count for this one.
#[test]
#[ignore = "requires bun"]
fn reads_of_a_group_count_for_that_group_only() {
    let sample = bun(TEST);
    let web = "  web: { tool: bun, parallel: true }\n";
    let other = "  other: { tool: bun, reads: [notes.md] }\n";
    let both = boundary(ALL, &format!("{web}{other}"));
    sample.config(&[("boundaries/app.yaml", &both)]);
    commit(sample.dir.path(), "two groups");
    state(&sample, "fresh");
    sample.write("notes.md", "not covered");
    state(&sample, "reused");
    configured(&sample, ALL, "  web: { tool: bun, reads: [notes.md] }\n");
    sample.write("notes.md", "now an input");
    reruns(&sample);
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
        ],
    );
    state(&sample, "fresh");
    state(&sample, "reused");
    sample.write("dep.js", "exports.no = () => true;");
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc}");
}

/// A project in a folder whose parent holds a web tool's settings file. The boundary counts the same
/// files whatever the parent holds, and the parent's settings do not stop an unchanged run from
/// reusing its pass.
#[test]
#[ignore = "requires bun"]
fn settings_above_the_project_leave_the_boundary_as_it_is() {
    for name in [
        "package.json",
        "tsconfig.json",
        "bunfig.toml",
        "vitest.config.ts",
        ".babelrc",
    ] {
        let (_parent, sample) = beside(name);
        state(&sample, "fresh");
        state(&sample, "reused");
        the_boundary_counts(&sample);
    }
}

/// A committed project in a folder that holds the settings file `setting` beside it.
fn beside(setting: &str) -> (tempfile::TempDir, Sample) {
    let parent = tempfile::tempdir().unwrap();
    let sample = Sample::on_disk_at(parent.path());
    let contents = if setting.ends_with("json") { "{}" } else { "" };
    std::fs::write(parent.path().join(setting), contents).unwrap();
    configure(&sample, "bun", "parallel: true");
    sample.write(
        "x.test.ts",
        "import { test } from 'bun:test';\ntest('ok', () => {});",
    );
    sample.write("notes.md", "one");
    sample.write(PROBE, "one");
    commit(sample.dir.path(), "web beside settings");
    (parent, sample)
}
