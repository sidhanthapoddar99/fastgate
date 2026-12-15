//! Every way a test file can reach a file, through the tools themselves: after an edit that breaks
//! a test file, that file runs and fails, and the ones that the edit cannot reach keep their result.

use super::*;

/// One test file: its name, its imports as `name from module`, its body, and the edit that breaks
/// it, as a path and the new text.
type Shape = (
    &'static str,
    &'static str,
    &'static str,
    (&'static str, &'static str),
);

const SHAPES: &[Shape] = &[
    (
        "imports",
        "v from ../lib/static.js",
        "is(v)",
        ("lib/static.js", "EXPORT v = 'no';"),
    ),
    (
        "asks",
        "",
        "const name = 'dynamic'; is((await LOAD(`../lib/${name}.js`)).v)",
        ("lib/dynamic.js", "EXPORT v = 'no';"),
    ),
    (
        "json",
        "v from ../data/x.json",
        "is(v)",
        ("data/x.json", "{\"v\":\"no\"}"),
    ),
    (
        "sync",
        "readFileSync from node:fs",
        "is(readFileSync('data/sync', 'utf8'))",
        ("data/sync", "no"),
    ),
    (
        "promises",
        "readFile from node:fs/promises",
        "is(await readFile('data/promises', 'utf8'))",
        ("data/promises", "no"),
    ),
    (
        "stream",
        "createReadStream from node:fs",
        "let all = ''; for await (const part of createReadStream('data/stream')) all += part; is(all)",
        ("data/stream", "no"),
    ),
    (
        "cached-one",
        "v from ../lib/cache.js",
        "is(v())",
        ("data/cached", "no"),
    ),
    (
        "cached-two",
        "v from ../lib/cache.js",
        "is(v())",
        ("data/cached", "no"),
    ),
    (
        "absent",
        "existsSync from node:fs",
        "is(existsSync('data/absent') ? 'no' : 'ok')",
        ("data/absent", "there"),
    ),
    (
        "no-module",
        "",
        "let v = 'ok'; try { v = (await LOAD('../lib/' + 'missing')).v; } catch {} is(v)",
        ("lib/missing.js", "EXPORT v = 'no';"),
    ),
    (
        "lists",
        "readdirSync from node:fs",
        "is(readdirSync('data/list').length === 1 ? 'ok' : 'no')",
        ("data/list/two", ""),
    ),
    (
        "lists-below",
        "readdirSync from node:fs",
        "is(readdirSync('data/tree', { recursive: true }).length === 2 ? 'ok' : 'no')",
        ("data/tree/deep/two", ""),
    ),
    (
        "lookup",
        "v from ../lib/lookup",
        "is(v)",
        ("lib/lookup.js", "EXPORT v = 'no';"),
    ),
    (
        "snapshot",
        "",
        "expect('ok').toMatchSnapshot()",
        (
            "test/__snapshots__/snapshot.test.js.snap",
            "SNAP exports[`snapshot 1`] = `\"no\"`;\n",
        ),
    ),
    (
        "node-child",
        "spawnSync from node:child_process",
        "const code = 'process.stdout.write(require(`fs`).readFileSync(`data/child`))'; \
         is(String(spawnSync(process.execPath, ['-e', code], { env: {} }).stdout))",
        ("data/child", "no"),
    ),
    (
        "other-child",
        "execFileSync from node:child_process",
        "is(String(execFileSync('cat', ['data/cat'])))",
        ("data/cat", "no"),
    ),
    (
        "thread",
        "Worker from node:worker_threads",
        "const code = 'require(`worker_threads`).parentPort.postMessage(require(`fs`).readFileSync(`data/thread`, `utf8`))'; \
         const worker = new Worker(code, { eval: true }); is(await new Promise((done) => worker.on('message', done)))",
        ("data/thread", "no"),
    ),
    (
        "sqlite",
        "DatabaseSync from node:sqlite",
        "let v = 'ok'; try { new DatabaseSync('data/db').exec('create temp table t (a)'); } catch { v = 'no'; } is(v)",
        (
            "data/db",
            "This file has been a database before somebody put a text of more than a hundred bytes in its place, so no one can open it.",
        ),
    ),
    // Last, because every test file depends on it.
    (
        "setup",
        "",
        "is(globalThis.fromSetup)",
        ("data/setup", "no"),
    ),
];

/// The shapes that no record can hold, so they run every time.
const ALWAYS: [&str; 4] = ["node-child", "other-child", "sqlite", "thread"];

const FILES: &[(&str, &str)] = &[
    ("lib/static.js", "EXPORT v = 'ok';"),
    ("lib/dynamic.js", "EXPORT v = 'ok';"),
    ("lib/lookup/index.js", "EXPORT v = 'ok';"),
    (
        "lib/cache.js",
        "IMPORT readFileSync from node:fs;\nlet kept;\nEXPORT v = () => (kept ??= readFileSync('data/cached', 'utf8'));",
    ),
    ("data/x.json", "{\"v\":\"ok\"}"),
    ("data/db", ""),
    ("data/list/one", ""),
    ("data/tree/deep/one", ""),
    ("README.md", "one"),
    (
        "setup.js",
        "IMPORT readFileSync from node:fs;\nglobalThis.fromSetup = readFileSync('data/setup', 'utf8');",
    ),
    (
        "test/__snapshots__/snapshot.test.js.snap",
        "SNAP exports[`snapshot 1`] = `\"ok\"`;\n",
    ),
];

const DATA: [&str; 8] = [
    "sync", "promises", "stream", "cached", "child", "cat", "thread", "setup",
];

/// `text` as a module of Jest, which reads CommonJS, or of Vitest.
fn written(text: &str, jest: bool) -> String {
    let lines = text.lines().map(|line| {
        let Some((name, module)) = line
            .strip_prefix("IMPORT ")
            .and_then(|line| line.trim_end_matches(';').split_once(" from "))
        else {
            return line.to_owned();
        };
        match jest {
            true => format!("const {{ {name} }} = require('{module}');"),
            false => format!("import {{ {name} }} from '{module}';"),
        }
    });
    let text: Vec<_> = lines.collect();
    let (export, load, snap) = match jest {
        true => (
            "exports.v =",
            "require",
            "// Jest Snapshot v1, https://jestjs.io/docs/snapshot-testing\n\n",
        ),
        false => (
            "export const v =",
            "import",
            "// Vitest Snapshot v1, https://vitest.dev/guide/snapshot.html\n\n",
        ),
    };
    let text = text.join("\n").replace("EXPORT v =", export);
    text.replace("LOAD(", &format!("{load}("))
        .replace("SNAP ", snap)
}

fn test_file((name, imports, body, _): &Shape, jest: bool) -> (String, String) {
    let import = match imports.is_empty() {
        true => String::new(),
        false => format!("IMPORT {imports};\n"),
    };
    let own = if jest {
        ""
    } else {
        "import { expect, test } from 'vitest';\n"
    };
    let text = format!(
        "{import}const is = (v) => expect(v).toBe('ok');\ntest('{name}', async () => {{ {body}; }});\n"
    );
    let path = format!("test/{name}.test.js");
    (path, format!("{own}{}", written(&text, jest)))
}

fn sample(runner: &str, modules: &str, more: &[(&str, &str)]) -> Sample {
    let jest = runner == "jest";
    let mut files: Vec<(String, String)> =
        SHAPES.iter().map(|shape| test_file(shape, jest)).collect();
    let data = DATA.map(|name| (format!("data/{name}"), "ok".to_owned()));
    files.extend(data);
    let written = FILES
        .iter()
        .chain(more)
        .map(|(path, text)| ((*path).to_owned(), written(text, jest)));
    files.extend(written);
    let config =
        format!("[target.web]\nrunner = '{runner}'\nthreads = 2\n[cache]\nreuse = 'opened'\n");
    files.push(("fastgate.toml".to_owned(), config));
    let files: Vec<_> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    real::project(runner, modules, &files)
}

fn kept(doc: &Value) -> usize {
    let files = &doc["targets"][0]["kept_files"]["files"];
    files
        .as_u64()
        .unwrap_or_else(|| panic!("no count of kept files: {doc:#}")) as usize
}

/// Breaks each shape in turn and puts the file back with the next edit. `all` counts the test files.
fn finds_each_break(runner: &str, sample: &Sample, all: usize) {
    let dir = sample.dir.path().to_owned();
    let (exit, .., doc) = real::run(sample, &[]);
    assert_eq!((exit, kept(&doc)), (0, 0), "{doc:#}");
    sample.write("README.md", "two");
    let (exit, .., doc) = real::run(sample, &[]);
    assert_eq!((exit, kept(&doc)), (0, all - ALWAYS.len()), "{doc:#}");

    let shapes = SHAPES.iter();
    let mut edits: Vec<(&str, &str)> = shapes.clone().map(|shape| shape.3).collect();
    edits.dedup();
    let mut red: Vec<&str> = Vec::new();
    for (path, text) in edits {
        let was = std::fs::read(dir.join(path)).ok();
        sample.write(path, &written(text, runner == "jest"));
        let (exit, _, _, failures, doc) = real::run(sample, &[]);
        let broken = shapes.clone().filter(|shape| shape.3.0 == path);
        let broken: Vec<&str> = broken.map(|shape| shape.0).collect();
        let want: Vec<_> = broken
            .iter()
            .map(|name| format!("test/{name}.test.js {name}"))
            .collect();
        let mut found: Vec<_> = failures.into_keys().collect();
        found.sort();
        assert_eq!((exit, found), (1, want), "{path}: {doc:#}");
        let again = broken
            .iter()
            .chain(&red)
            .filter(|name| !ALWAYS.contains(name));
        let rest = all - ALWAYS.len() - again.count();
        // A new file can answer the import or change the list of one test file more.
        let right = match (broken[0], runner) {
            // Vite does not say which module asked for a path that the code put together.
            ("setup", _) | ("no-module", "vitest") => kept(&doc) == 0,
            _ => (rest - 1..=rest).contains(&kept(&doc)),
        };
        assert!(right, "{path}: {} kept, not {rest}: {doc:#}", kept(&doc));
        match was {
            Some(was) => std::fs::write(dir.join(path), was).unwrap(),
            None => std::fs::remove_file(dir.join(path)).unwrap(),
        }
        red = broken;
    }
    an_empty_file_is_red_and_all_can_be_kept(sample, all);
}

fn an_empty_file_is_red_and_all_can_be_kept(sample: &Sample, all: usize) {
    let dir = sample.dir.path().join("test");
    // The last break was in every test file's setup, so none has a result to keep. The edit of a
    // file that no test reads makes them run, where the checkout as it was would be reused whole.
    sample.write("README.md", "after the breaks");
    assert_eq!(real::run(sample, &[]).0, 0);
    let was = std::fs::read(dir.join("imports.test.js")).unwrap();
    sample.write("test/imports.test.js", "");
    let (exit, _, _, failures, doc) = real::run(sample, &[]);
    let found: Vec<_> = failures.into_keys().collect();
    assert_eq!((exit, found.len()), (1, 1), "{doc:#}");
    assert!(found[0].starts_with("test/imports.test.js"), "{found:?}");
    assert!(kept(&doc) > 0, "{doc:#}");
    std::fs::write(dir.join("imports.test.js"), was).unwrap();

    for name in ALWAYS {
        std::fs::remove_file(dir.join(format!("{name}.test.js"))).unwrap();
    }
    for (text, least) in [("three", 1), ("four", all - ALWAYS.len())] {
        sample.write("README.md", text);
        let (exit, .., doc) = real::run(sample, &[]);
        assert_eq!(exit, 0, "{doc:#}");
        assert!(kept(&doc) >= least, "{doc:#}");
    }
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with a Vitest that is recorded"]
fn vitest_runs_each_test_file_that_an_edit_breaks() {
    let config = "export default { test: { setupFiles: ['./setup.js'] } };";
    let glob = "import { expect, test } from 'vitest';\nconst all = import.meta.glob('../lib/glob/*.js');\n\
                test('glob', () => { expect(Object.keys(all)).toHaveLength(1); });\n";
    let more = [
        ("vitest.config.js", config),
        ("test/glob.test.js", glob),
        ("lib/glob/one.js", ""),
    ];
    let sample = sample("vitest", "FG_WEB_VITEST", &more);
    let (exit, .., doc) = real::run(&sample, &[]);
    assert_eq!(
        (exit, &doc["targets"][0]["kept_files"]["always"]),
        (0, &5.into()),
        "{doc:#}"
    );
    // A glob of Vite runs every time, so it is out of the count of the other files.
    sample.write("lib/glob/two.js", "");
    let (exit, _, _, failures, doc) = real::run(&sample, &[]);
    assert_eq!((exit, failures.len()), (1, 1), "{doc:#}");
    std::fs::remove_file(sample.dir.path().join("test/glob.test.js")).unwrap();
    sample.write("vitest.config.js", &format!("{config}\n"));
    finds_each_break("vitest", &sample, SHAPES.len());
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with a Jest that is recorded"]
fn jest_runs_each_test_file_that_an_edit_breaks() {
    let more = [(
        "jest.config.js",
        "module.exports = { setupFiles: ['./setup.js'] };",
    )];
    let sample = sample("jest", "FG_WEB_JEST", &more);
    finds_each_break("jest", &sample, SHAPES.len());
}

/// The recorder's path code with the rules of each system, and a disk that gives these real names.
#[test]
#[ignore = "requires node"]
fn the_recorder_names_a_path_the_same_way_on_each_system() {
    const CHECK: &str = r#"
const path = require("node:path");
const { insideOf } = require(process.argv[1]);
const same = (real) => (folder) => {
  if (folder.endsWith("gone")) throw new Error("ENOENT");
  return real[folder] ?? folder;
};
const mac = insideOf("/private/tmp/app", path.posix, same({ "/tmp/app/lib": "/private/tmp/app/lib", "/private/tmp/app/LIB": "/private/tmp/app/lib" }));
const win = insideOf("C:\\app", path.win32, same({ "c:\\APP\\Lib": "C:\\app\\lib" }));
const linux = insideOf("/app", path.posix, same({ "/app/linked": "/app/lib", "/app/out": "/elsewhere" }));
const found = [
  mac("/tmp/app/lib/a.js"), mac("/tmp/app/lib/gone/a.js"), mac("/private/tmp/app/LIB/a.js"), mac("/private/tmp/application/a.js"),
  win("c:\\APP\\Lib\\a.js"), win("C:/app/lib/a.js"), win("file:///C:/app/lib/a.js"), win("D:\\app\\a.js"), win("C:\\app\\node_modules\\x\\a.js"),
  linux("/app/linked/a.js"), linux("/app/out/a.js"), linux("/app/..a/b.js"), linux("/app"), linux(Buffer.from("/app/lib/a.js")), linux(3), linux("\0virtual"),
];
console.log(JSON.stringify(found));
"#;
    let recorder = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../reporters/opened/record.cjs"
    );
    let out = std::process::Command::new("node")
        .args(["-e", CHECK, recorder])
        .output()
        .expect("node");
    let found: Value = serde_json::from_slice(&out.stdout).expect("a list");
    let lib = "lib/a.js";
    let want = serde_json::json!([
        lib,
        "lib/gone/a.js",
        lib,
        null,
        lib,
        lib,
        lib,
        null,
        null,
        lib,
        null,
        "..a/b.js",
        "",
        lib,
        null,
        null
    ]);
    assert_eq!(found, want);
}
