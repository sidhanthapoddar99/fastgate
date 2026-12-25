//! What a run advises when a program under a Cargo build folder moved between its looks. The folder
//! may be left out of every key only when nothing in the whole project reads from it.
use super::*;
use crate::process::redact::Redactor;
use crate::verdict_cache::cargo_advice;
use fastgate_workspace::git::Repo;

const PROGRAM: &str = "scratch/rust/debug/helper.wasm";
const OWNER: &str = "that `builder.unit` names as `target-dir`";
const LEAVE_OUT: &str = "add `/rust/` to `scratch/.fastignore`";
/// The boundary whose Rust tests say whose build folder it is.
const BUILDER: (&str, &str) = ("builder", "scratch/rust");

/// A file of the project, with its text.
type File = (String, String);

/// A boundary of Rust tests that no run selects by itself, and that build in `dir`.
fn builder((name, dir): (&str, &str)) -> File {
    let text = format!(
        "language: rust\npaths: [Cargo.toml, 'src/**']\ntarget-dir: {dir}\nlint: false\n\
         format: false\ntypecheck: false\ntest: {{ unit: {{ when: asked }} }}\n"
    );
    (format!(".fastgate/boundaries/{name}.yaml"), text)
}

/// A command that no run selects by itself, with this `line`.
fn reader(line: &str) -> File {
    let text =
        format!("paths: [reader/**]\ncustom: {{ t: {{ type: test, when: asked, {line} }} }}\n");
    (".fastgate/boundaries/reader.yaml".to_owned(), text)
}

fn file(path: &str, text: &str) -> File {
    (path.to_owned(), text.to_owned())
}

fn with_builder(more: Vec<File>) -> Vec<File> {
    [vec![builder(BUILDER)], more].concat()
}

/// The advice for the program in a project with these `files` more.
fn advice(files: &[File], redactor: &Redactor) -> String {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    for (path, text) in [
        (".fastgate/fastgate.yaml", ""),
        (
            ".fastgate/boundaries/fixture.yaml",
            "paths: ['**']\ncustom:\n  \
             a: { type: test, run: [sh, check], reads: [published/app] }\n",
        ),
        ("check", "true\n"),
        ("Cargo.toml", "[package]\nname='fixture'\nversion='0.1.0'\n"),
        ("src/lib.rs", "#[test]\nfn works() {}\n"),
        (".gitignore", "/scratch/rust/\n/published/\n"),
        ("published/app", "good\n"),
        ("scratch/.fastignore", "/unused/\n"),
        ("scratch/tests/keep", ""),
        ("scratch/rust/release/tool", "program"),
        (PROGRAM, "old"),
    ] {
        write(path, text);
    }
    for (path, text) in files {
        write(path, text);
    }
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone())));
    let loaded = loaded.unwrap_or_else(|faults| panic!("{faults:#?}"));
    let repo = Repo::open(&root).unwrap();
    cargo_advice::program(&loaded, &repo, redactor, Path::new(PROGRAM), false).unwrap_or_default()
}

/// What a project adds, and the words that its advice has and lacks.
struct Row<'a> {
    why: &'a str,
    files: Vec<File>,
    says: &'a [&'a str],
    never: &'a [&'a str],
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self {
            why: "",
            files: vec![builder(BUILDER)],
            says: &[OWNER],
            never: &[".fastignore"],
        }
    }
}

fn check(rows: &[Row<'_>]) {
    for row in rows {
        let said = advice(&row.files, &Redactor::default());
        for words in row.says {
            assert!(said.contains(words), "{}: no {words:?} in {said}", row.why);
        }
        for words in row.never {
            assert!(!said.contains(words), "{}: {words:?} in {said}", row.why);
        }
    }
}

#[test]
fn a_build_folder_may_be_left_out_only_when_nothing_reads_from_it() {
    check(&[
        Row {
            why: "nothing reads from it",
            says: &[OWNER, PROGRAM, "`recipes`", "`reads`", LEAVE_OUT],
            never: &["written by"],
            ..Row::default()
        },
        Row {
            why: "a check reads its dep-info",
            files: with_builder(vec![reader(
                "run: [sh, check], reads: ['scratch/rust/debug/*.d']",
            )]),
            ..Row::default()
        },
        Row {
            why: "the project keeps it",
            files: with_builder(vec![file(".fastignore", "!/scratch/rust/\n")]),
            ..Row::default()
        },
        Row {
            why: "a check reads a program in it",
            files: with_builder(vec![reader(
                "run: [sh, check], reads: [scratch/rust/release/tool]",
            )]),
            ..Row::default()
        },
        Row {
            why: "a check runs a program in it from the folder above",
            files: with_builder(vec![reader(
                "root: scratch, run: [rust/release/tool], reads: []",
            )]),
            ..Row::default()
        },
        Row {
            why: "a check runs a program in it from a folder beside it",
            files: with_builder(vec![reader(
                "root: scratch/tests, run: [../rust/release/tool], reads: []",
            )]),
            ..Row::default()
        },
    ]);
}

#[test]
fn a_changed_program_names_the_one_check_that_declares_its_folder() {
    let nobody = |dir: &'static str| Row {
        why: dir,
        files: vec![builder(BUILDER), builder(("second", dir))],
        says: &[],
        never: &["names as `target-dir`"],
    };
    let program = |more: Vec<File>| Row {
        files: with_builder(more),
        ..Row::default()
    };
    check(&[
        Row {
            why: "one check declares it",
            says: &[OWNER, PROGRAM, "`recipes`", "`reads`", LEAVE_OUT],
            never: &["written by"],
            ..program(vec![])
        },
        nobody("scratch/rust"),
        nobody("scratch"),
        nobody("scratch/rust/debug"),
        Row {
            why: "another build folder lies in it",
            ..program(vec![builder(("second", "scratch/rust/release"))])
        },
        Row {
            why: "a check reads the program",
            ..program(vec![reader(&format!(
                "run: [sh, check], reads: [{PROGRAM}]"
            ))])
        },
        Row {
            why: "the project keeps the program",
            ..program(vec![file(
                "scratch/.fastignore",
                "!/rust/debug/helper.wasm\n",
            )])
        },
    ]);
    let hidden = Redactor::from_vars([("ACCESS_TOKEN", "builder")]);
    let said = advice(&[builder(BUILDER)], &hidden);
    assert!(said.contains("names as `target-dir`"), "{said}");
    assert!(!said.contains("builder"), "{said}");
}

/// A lint finds its tool and its files from its own root.
#[test]
fn a_lint_whose_tool_lies_in_the_build_folder_keeps_it_counted() {
    for (root, tool, offer) in [
        ("app", "../scratch/rust/debug/oxlint", false),
        ("scratch", "rust/debug/oxlint", false),
        ("tools", "rust/debug/oxlint", true),
    ] {
        let web = format!(
            "language: typescript\nroot: {root}\npaths: ['{root}/web/*.ts']\nformat: false\n\
             typecheck: false\n"
        );
        let tools =
            format!("tools: {{ lint: {{ name: oxlint, version: 1.95.0, run: [{tool}] }} }}\n");
        let says = [OWNER, LEAVE_OUT];
        check(&[Row {
            why: &format!("{root}, {tool}"),
            files: vec![
                builder(BUILDER),
                file(".fastgate/boundaries/web.yaml", &web),
                file(".fastgate/languages/typescript.yaml", &tools),
                file(&format!("{root}/{tool}"), "tool"),
                file(&format!("{root}/web/main.ts"), "export {};"),
                file(&format!("{root}/package.json"), "{}"),
            ],
            says: &says[..1 + usize::from(offer)],
            never: if offer { &[] } else { &[".fastignore"] },
        }]);
    }
}

fn yaml_advice(files: &[(&str, &str)]) -> String {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(".fastgate/fastgate.yaml", "");
    write(
        ".fastgate/boundaries/fixture.yaml",
        "paths: ['**']\nlanguage: rust\ntest:\n  builder:\n    when: asked\n    \
         target-dir: scratch/rust\ncustom:\n  a:\n    type: test\n    run: [sh, check]\n    \
         reads: [published/app]\n",
    );
    for (path, text) in [
        ("check", "true\n"),
        ("Cargo.toml", "[package]\nname='fixture'\nversion='0.1.0'\n"),
        ("src/lib.rs", ""),
        (".gitignore", "/scratch/rust/\n/published/\n"),
        ("published/app", "good\n"),
        ("scratch/.fastignore", "/unused/\n"),
        ("scratch/tests/keep", ""),
        ("scratch/rust/release/tool", "program"),
        (PROGRAM, "old"),
    ] {
        write(path, text);
    }
    for (path, text) in files {
        write(path, text);
    }
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let repo = Repo::open(&root).unwrap();
    cargo_advice::program(
        &loaded,
        &repo,
        &Redactor::default(),
        Path::new(PROGRAM),
        false,
    )
    .unwrap_or_default()
}

#[test]
fn a_recipe_or_resource_reading_the_build_folder_keeps_it_counted() {
    let plain = yaml_advice(&[]);
    assert!(
        plain.contains(LEAVE_OUT),
        "baseline should offer fastignore: {plain}"
    );
    for (why, file) in [
        (
            "a recipe reads from the build folder",
            (
                ".fastgate/recipes/pub.yaml",
                "run: [cp, scratch/rust/release/tool, published/other]\nreads: ['scratch/rust/release/*']\nwrites: [published/other]\n",
            ),
        ),
        (
            "a resource runs a binary from the build folder",
            (
                ".fastgate/resources/svc.yaml",
                "services:\n  top:\n    run: [scratch/rust/release/tool]\n    reads: []\n    cleanup: ['true']\n",
            ),
        ),
    ] {
        let said = yaml_advice(&[file]);
        assert!(
            said.contains("that `fixture.builder` names as `target-dir`"),
            "{why}: {said}"
        );
        assert!(!said.contains(".fastignore"), "{why}: {said}");
    }
}
