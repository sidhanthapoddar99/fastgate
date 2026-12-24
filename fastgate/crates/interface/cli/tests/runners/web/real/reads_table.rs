//! The reads table of a web target adds file inputs to its boundary and never removes any: every
//! listed file in the lane counts, whatever the test imports, and a project that wants a smaller
//! key splits the boundary. A tracked doc that no config line names is left out of the key.

use super::{Sample, project, run};
use crate::common::commit;

const TABLE: &str = ".fastgate/reads.toml";
/// A tracked file that nothing imports and no doc rule leaves out.
const PROBE: &str = "notes.dat";
/// The fixture's config with the tracked doc `notes.md` named in its boundary's `include`.
const NAMED_DOC: &str = "[boundary.fixture]\npaths = ['**']\ninclude = ['notes.md']\n\
                         [target.web]\nboundary = 'fixture'\nrunner = 'bun'\nparallel = true\n";
/// A boundary that holds the TypeScript and the package manifest and nothing else, so `data/`,
/// `shared.txt` and the probe lie outside it.
const CODE_LANE: &str = "[boundary.fixture]\npaths = ['*.ts', 'package.json']\n\
                         [target.web]\nboundary = 'fixture'\nrunner = 'bun'\nparallel = true\n";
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
            (PROBE, "notes"),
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

/// The target runs again because what its key holds changed, as `what` names it: `files` for a file
/// of its lane, and `tools` for a read that the table adds, which the key holds among its facts.
#[track_caller]
fn reruns_for(sample: &Sample, what: &str) {
    let (exit, .., doc) = run(sample, &[]);
    assert_eq!(exit, 0, "{doc}");
    let cache = &doc["targets"][0]["cache"];
    assert_eq!(cache["state"], "fresh", "{doc}");
    let changed = cache["changed"].as_array();
    assert!(
        changed.is_some_and(|all| all.iter().any(|kind| kind == what)),
        "{doc}"
    );
}

/// Writes `text` to `file`, commits the checkout, and runs the target fresh once and reused once.
#[track_caller]
fn committed(sample: &Sample, file: &str, text: &str) {
    sample.write(file, text);
    commit(sample.dir.path(), "settle the checkout");
    state(sample, "fresh");
    state(sample, "reused");
}

/// What the key of a target whose boundary holds the whole checkout counts, whatever its table
/// says: the doc alone reuses, the file that nothing imports runs it again, and the doc runs it
/// again once a committed `include` names it.
#[track_caller]
fn the_lane_counts(sample: &Sample) {
    sample.write("notes.md", "an edited doc");
    state(sample, "reused");
    sample.write(PROBE, "an edited file");
    reruns_for(sample, "files");
    state(sample, "reused");
    committed(sample, "fastgate.toml", NAMED_DOC);
    sample.write("notes.md", "a named doc");
    reruns_for(sample, "files");
}

/// The table adds its own and its shared reads to a boundary that does not hold them, and the
/// boundary alone decides the rest: a file in it that nothing imports counts, and a file outside
/// it that no read names does not. An older rule let the table narrow the key to the imports.
#[test]
#[ignore = "requires bun"]
fn a_table_adds_its_own_and_shared_reads_to_the_lane() {
    let sample = bun(TEST, "[web]\nweb = ['data/**']\n'*' = ['shared.txt']\n");
    sample.write("shared.txt", "one");
    committed(&sample, "fastgate.toml", CODE_LANE);
    sample.write("notes.md", "new notes");
    sample.write(PROBE, "outside the lane");
    state(&sample, "reused");
    sample.write("unused.ts", "export const unused = false;");
    reruns_for(&sample, "files");
    state(&sample, "reused");
    // A file that Git does not track yet counts as one of the lane's files, because the look lists
    // untracked files beside the tracked ones. A new test file also adds what it imports, but the
    // lane's files alone already run the target again, and its failure fails the run.
    sample.write("new.ts", "export const fresh = 1;");
    reruns_for(&sample, "files");
    state(&sample, "reused");
    let failing =
        "import { expect, test } from 'bun:test';\ntest('new', () => expect(1).toBe(2));\n";
    sample.write("new.test.ts", failing);
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    let changed = doc["targets"][0]["cache"]["changed"].as_array();
    assert!(
        changed.is_some_and(|all| all.iter().any(|kind| kind == "files")),
        "{doc}"
    );
    std::fs::remove_file(sample.dir.path().join("new.test.ts")).expect("remove the new test");
    state(&sample, "reused");
    for (path, what) in [
        ("data/extra.txt", "tools"),
        ("shared.txt", "tools"),
        ("package.json", "files"),
    ] {
        sample.write(path, "{}");
        reruns_for(&sample, what);
        state(&sample, "reused");
    }
    sample.write("value.ts", "export const value = 2;");
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc}");
    assert!(doc["targets"][0]["reused"].is_null(), "{doc}");
}

#[test]
#[ignore = "requires bun"]
fn a_dynamic_import_or_data_read_counts_the_whole_lane() {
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
        the_lane_counts(&sample);
        sample.write("value.ts", "export const value = 2;");
        sample.write("data/value.txt", "2");
        assert_eq!(run(&sample, &[]).0, 1, "{body}");
    }
}

#[test]
#[ignore = "requires bun"]
fn missing_promises_wildcards_setup_and_links_count_the_whole_lane() {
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
        the_lane_counts(&sample);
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

/// A committed table edit takes effect at once: a read it adds for the target counts, even a doc
/// that the key leaves out otherwise, and a read it adds only for another target does not.
#[test]
#[ignore = "requires bun"]
fn a_table_edit_adds_its_reads_to_the_matching_target_only() {
    let sample = bun(TEST, "[web]\nweb = []\n");
    state(&sample, "fresh");
    sample.write("notes.md", "other");
    state(&sample, "reused");
    committed(&sample, TABLE, "[web]\nweb = ['notes.md']\n");
    sample.write("notes.md", "now an input");
    reruns_for(&sample, "tools");
    committed(&sample, TABLE, "[web]\nother = ['notes.md']\n");
    sample.write("notes.md", "not covered");
    state(&sample, "reused");
    the_lane_counts(&sample);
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

/// A project in a folder whose parent holds a web tool's settings file. The lane counts the same
/// files whatever the parent holds, and the parent's settings do not stop an unchanged run from
/// reusing its pass.
#[test]
#[ignore = "requires bun"]
fn ancestor_settings_leave_the_lane_as_it_is() {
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
        the_lane_counts(&sample);
    }
}

/// A committed project in a folder that holds the settings file `setting` beside it.
fn beside(setting: &str) -> (tempfile::TempDir, Sample) {
    let parent = tempfile::tempdir().unwrap();
    let sample = Sample::on_disk_at(parent.path());
    let contents = if setting.ends_with("json") { "{}" } else { "" };
    std::fs::write(parent.path().join(setting), contents).unwrap();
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
    sample.write(PROBE, "one");
    commit(sample.dir.path(), "web beside settings");
    (parent, sample)
}
