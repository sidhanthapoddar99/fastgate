//! What a run advises when a file under a Cargo build folder moved between its looks. The folder may
//! be left out of every key only when nothing in the whole project reads from it.
use super::*;
use crate::process::redact::Redactor;
use crate::verdict_cache::preparation_note;
use fastgate_cache::ordinary::PreparationOutcome;
use fastgate_workspace::git::Repo;

const DEP: &str = "scratch/rust/debug/app.d";
const PROGRAM: &str = "scratch/rust/debug/helper.wasm";
const DEP_INFO: &str = "probable Cargo dep-info";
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

/// The advice for `moved` in a project with these `files` more.
fn advice(files: &[File], moved: &str, redactor: &Redactor) -> String {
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
        (DEP, "deps\n"),
        (PROGRAM, "old"),
    ] {
        write(path, text);
    }
    // The file that marks a folder as one of Cargo's.
    if !files.iter().any(|(path, _)| path.ends_with("CACHEDIR.TAG")) {
        write("scratch/rust/.rustc_info.json", "{}");
    }
    for (path, text) in files {
        write(path, text);
    }
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone())));
    let loaded = loaded.unwrap_or_else(|faults| panic!("{faults:#?}"));
    let repo = Repo::open(&root).unwrap();
    let (outcome, project) = (PreparationOutcome::Retried, Some((&loaded, &repo)));
    preparation_note::change("stage", outcome, [moved.into()], 0, redactor, project).remedy
}

/// What a project adds, the file that moved in it, and the words that its advice has and lacks.
struct Row<'a> {
    why: &'a str,
    files: Vec<File>,
    moved: &'a str,
    says: &'a [&'a str],
    never: &'a [&'a str],
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self {
            why: "",
            files: Vec::new(),
            moved: DEP,
            says: &[DEP_INFO],
            never: &[".fastignore"],
        }
    }
}

fn check(rows: &[Row<'_>]) {
    for row in rows {
        let said = advice(&row.files, row.moved, &Redactor::default());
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
            says: &[DEP_INFO, "`scratch/rust` separate", LEAVE_OUT],
            never: &[],
            ..Row::default()
        },
        Row {
            why: "a check reads its dep-info",
            files: vec![reader(
                "run: [sh, check], reads: ['scratch/rust/debug/*.d']",
            )],
            ..Row::default()
        },
        Row {
            why: "the project keeps it",
            files: vec![file(".fastignore", "!/scratch/rust/\n")],
            ..Row::default()
        },
        Row {
            why: "a check reads a program in it",
            files: vec![reader(
                "run: [sh, check], reads: [scratch/rust/release/tool]",
            )],
            ..Row::default()
        },
        Row {
            why: "a check runs a program in it from the folder above",
            files: vec![reader("root: scratch, run: [rust/release/tool], reads: []")],
            ..Row::default()
        },
        Row {
            why: "a check runs a program in it from a folder beside it",
            files: vec![reader(
                "root: scratch/tests, run: [../rust/release/tool], reads: []",
            )],
            ..Row::default()
        },
        Row {
            why: "another tool's cache",
            files: vec![file(
                "scratch/rust/CACHEDIR.TAG",
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            )],
            says: &[],
            never: &["Cargo", ".fastignore"],
            ..Row::default()
        },
    ]);
}

#[test]
fn a_changed_program_names_the_one_check_that_declares_its_folder() {
    let nobody = |dir: &'static str| Row {
        why: dir,
        files: vec![builder(BUILDER), builder(("second", dir))],
        moved: PROGRAM,
        says: &[],
        never: &["names as `target-dir`"],
    };
    let program = |more: Vec<File>| Row {
        files: [vec![builder(BUILDER)], more].concat(),
        moved: PROGRAM,
        says: &[OWNER],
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
    let said = advice(&[builder(BUILDER)], PROGRAM, &hidden);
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
            moved: PROGRAM,
            says: &says[..1 + usize::from(offer)],
            never: if offer { &[] } else { &[".fastignore"] },
        }]);
    }
}
