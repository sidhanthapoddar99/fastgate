//! An edit that makes a check red: the gate asks for that check, and no earlier pass answers for
//! it. Each table is one small project whose checks are green before every edit.

use super::Project;
use serde_json::Value;

/// What was edited, the file, its new text, and the checks that are red then.
pub(super) type Edit<'a> = (&'a str, &'a str, &'a str, &'a [&'a str]);

pub(super) const ALL: &str = "checks: { fail-fast: false }\n";

/// The checks of a report that failed.
fn failed(report: &Value) -> Vec<String> {
    let rungs = report["rungs"].as_array().into_iter().flatten();
    let tests = rungs.map(|rung| &rung["details"]).chain([report]);
    let targets = tests.flat_map(|at| at["targets"].as_array().into_iter().flatten());
    let red = targets.filter(|target| target["status"] == "failed");
    red.map(|target| target["name"].as_str().expect("a name").to_owned())
        .collect()
}

/// The first error of a report that judged nothing.
fn said(report: &Value) -> String {
    let rows = report["diagnostics"].as_array().into_iter().flatten();
    let mut errors = rows.filter(|row| row["severity"] == "error");
    errors.next().map_or_else(String::new, |row| {
        format!("{}: {} {}", row["code"], row["cause"], row["notes"])
    })
}

/// Makes each edit alone and says which of them the gate or a run answered with something else than
/// the red checks.
pub(super) fn each_edit_is_seen(project: &Project, edits: &[Edit<'_>]) {
    let (report, exit) = project.ask(&["gate", "--all"]);
    assert_eq!(exit, 0, "the start: {report:#}");
    let mut wrong = Vec::new();
    for (what, file, text, red) in edits {
        let path = project.root().join(file);
        // A file that is not there yet is a new one, and goes again.
        let before = std::fs::read_to_string(&path).ok();
        project.write(file, text);
        for command in ["gate", "run"] {
            let (report, exit) = project.ask(&[command]);
            if (failed(&report), exit) != (red.iter().map(|at| (*at).to_owned()).collect(), 1) {
                let (got, why) = (failed(&report), said(&report));
                wrong.push(format!(
                    "{what}: `{command}` has the exit {exit}, red {got:?} {why}"
                ));
            }
        }
        match before {
            Some(before) => std::fs::write(path, before).expect("written"),
            None => std::fs::remove_file(path).expect("removed"),
        }
        let (report, exit) = project.ask(&["run"]);
        if exit != 0 {
            let got = failed(&report);
            wrong.push(format!("{what}, taken back: the exit {exit}, red {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_edit_of_what_a_recipe_uses_brings_its_checks_back() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [sh, tools/make.sh]\nreads: [data/**]\nwrites: [out/**]\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: [grep, -qx, ok1, out/made], reads: [], recipes: [gen] }\n",
        ),
        ("api/code", "1"),
        ("data/word", "ok"),
        (
            "tools/make.sh",
            ". tools/part.sh\nmkdir -p out\necho \"$(cat data/word)$PART\" > out/made\n",
        ),
        ("tools/part.sh", "PART=1\n"),
        (".gitignore", "out\n"),
    ]);
    let red: &[&str] = &["api.t"];
    each_edit_is_seen(
        &project,
        &[
            ("a file in its `reads`", "data/word", "bad", red),
            ("its script", "tools/make.sh", "echo bad > out/made\n", red),
            ("a script behind it", "tools/part.sh", "PART=2\n", red),
        ],
    );
}

/// The check names the last block alone, and nothing else asks for the first one.
#[test]
fn an_edit_of_what_the_first_block_of_a_chain_uses_brings_the_check_back() {
    let recipe = "blocks:\n  \
         first: { run: [cp, data/word, made-first], reads: [data/**], writes: [made-first] }\n  \
         last: { depends-on: [first], run: [cp, made-first, made-last], reads: [made-first], \
         writes: [made-last] }\n";
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (".fastgate/recipes/gen.yaml", recipe),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: [grep, -qx, ok, made-last], reads: [], recipes: [gen.last] }\n",
        ),
        ("api/code", "1"),
        ("data/word", "ok\n"),
        (".gitignore", "made-*\n"),
    ]);
    let red: &[&str] = &["api.t"];
    each_edit_is_seen(
        &project,
        &[("a file of `first`", "data/word", "bad\n", red)],
    );
}

/// `docs` in a path says nothing of the code there, such as a page of a web app.
#[test]
fn an_edit_of_code_below_a_docs_folder_brings_its_check_back() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/web.yaml",
            "paths: [web/**]\ncustom:\n  \
             pages: { type: test, run: [sh, tools/run.sh], reads: [] }\n",
        ),
        ("web/docs/page.tsx", "ok"),
        ("web/docs/package.json", "ok"),
        ("web/docs/guide.md", "ok"),
        (
            "tools/run.sh",
            "for page in */docs/*.tsx */docs/*.json; do grep -q ok \"$page\" || exit 1; done\n",
        ),
    ]);
    let red: &[&str] = &["web.pages"];
    each_edit_is_seen(
        &project,
        &[
            ("a page", "web/docs/page.tsx", "bad", red),
            ("a new page", "web/docs/more.tsx", "bad", red),
            ("the package", "web/docs/package.json", "bad", red),
        ],
    );
    for document in [
        "web/docs/guide.md",
        "web/docs/shot.png",
        "web/docs/more.txt",
    ] {
        project.write(document, "new");
        let (report, exit) = project.ask(&["gate"]);
        let test = &report["rungs"][2];
        assert_eq!((exit, &test["name"]), (0, &"test".into()), "{report:#}");
        assert_eq!(test["status"], "no-work", "{document}: {report:#}");
        let (report, exit) = project.ask(&["run"]);
        let pages = &report["targets"][0];
        assert_eq!(exit, 0, "{document}: {report:#}");
        assert!(!pages["reused"].is_null(), "{document}: {report:#}");
    }
}

#[test]
fn an_edit_of_what_a_command_names_brings_its_check_back() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             script: { type: test, run: [sh, tools/run.sh], reads: [] }\n  \
             make: { type: test, run: [make, -s, check], reads: [] }\n",
        ),
        ("api/code", "1"),
        ("tools/run.sh", ". tools/part.sh\ntest \"$PART\" = 1\n"),
        ("tools/part.sh", "PART=1\n"),
        ("Makefile", "check:\n\ttrue\n"),
    ]);
    let red: &[&str] = &["api.script"];
    each_edit_is_seen(
        &project,
        &[
            ("its script", "tools/run.sh", "exit 1\n", red),
            ("a script behind it", "tools/part.sh", "PART=2\n", red),
            (
                "its Makefile",
                "Makefile",
                "check:\n\tfalse\n",
                &["api.make"],
            ),
        ],
    );
}

#[test]
fn an_edit_of_a_file_that_a_command_names_brings_its_check_back() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             file: { type: test, run: [grep, -q, ok, conf/file.txt], reads: [] }\n  \
             option: { type: test, run: [sh, tools/run.sh, --with=conf/option.txt], reads: [] }\n  \
             folder: { type: test, run: [grep, -rq, ok, conf/folder], reads: [] }\n  \
             env: { type: test, run: [sh, tools/run.sh], env: { WITH: '{project}/conf/env.txt' }, \
             reads: [] }\n  \
             text: { type: test, run: [sh, -c, 'grep -q ok < conf/text.txt'], reads: [] }\n",
        ),
        ("api/code", "1"),
        ("tools/run.sh", "grep -q ok \"${WITH:-${1#--with=}}\"\n"),
        ("conf/file.txt", "ok"),
        ("conf/option.txt", "ok"),
        ("conf/folder/file.txt", "ok"),
        ("conf/env.txt", "ok"),
        ("conf/text.txt", "ok"),
    ]);
    each_edit_is_seen(
        &project,
        &[
            ("a file", "conf/file.txt", "bad", &["api.file"]),
            (
                "a file in an option",
                "conf/option.txt",
                "bad",
                &["api.option"],
            ),
            ("a folder", "conf/folder/file.txt", "bad", &["api.folder"]),
            ("a file in `env`", "conf/env.txt", "bad", &["api.env"]),
            (
                "a file in a shell's text",
                "conf/text.txt",
                "bad",
                &["api.text"],
            ),
        ],
    );
}

#[test]
fn an_edit_of_what_a_service_uses_brings_its_checks_back() {
    // Each start gets a folder of its own, because the one before may still be there.
    let service = |start: &str, more: &str| {
        format!(
            "    run: {start}\n    cleanup: [sh, -c, 'true']\n    request: {{ HERE: folder }}\n    \
             export: [HERE]\n{more}"
        )
    };
    let services = format!(
        "services:\n  script:\n{}  folder:\n{}",
        service("[sh, tools/start.sh, '{HERE}']", "    reads: [data/**]\n"),
        service("[cp, -r, image, '{HERE}/image']", ""),
    );
    let check = |name: &str, file: &str| {
        format!(
            "  {name}: {{ type: test, run: [sh, -c, 'grep -qx ok1 \"$HERE/{file}\"'], reads: [], \
             resources: [db.{name}] }}\n"
        )
    };
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (".fastgate/resources/db.yaml", &services),
        (
            ".fastgate/boundaries/api.yaml",
            &format!(
                "paths: [api/**]\ncustom:\n{}{}",
                check("script", "made"),
                check("folder", "image/word")
            ),
        ),
        ("api/code", "1"),
        ("data/word", "ok"),
        ("image/word", "ok1"),
        (
            "tools/start.sh",
            ". tools/part.sh\necho \"$(cat data/word)$PART\" > \"$1/made\"\n",
        ),
        ("tools/part.sh", "PART=1\n"),
    ]);
    let red: &[&str] = &["api.script"];
    each_edit_is_seen(
        &project,
        &[
            ("a file in its `reads`", "data/word", "bad", red),
            (
                "its script",
                "tools/start.sh",
                "echo bad > \"$1/made\"\n",
                red,
            ),
            ("a script behind it", "tools/part.sh", "PART=2\n", red),
            (
                "a folder that a command names",
                "image/word",
                "bad",
                &["api.folder"],
            ),
        ],
    );
}
