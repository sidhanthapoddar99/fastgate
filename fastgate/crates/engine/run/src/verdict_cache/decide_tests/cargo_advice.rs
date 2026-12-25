//! What a run advises when a program under a Cargo build folder moved between its looks. The folder
//! may be left out of every key only when nothing in the whole project reads from it.
use super::*;
use crate::process::redact::Redactor;
use crate::verdict_cache::cargo_advice;
use fastgate_workspace::git::Repo;

const PROGRAM: &str = "scratch/rust/debug/helper.wasm";
const OWNER: &str = "that `builder` names as `target-dir`";
const LEAVE_OUT: &str = "add `/rust/` to `scratch/.fastignore`";
/// A target that no run selects by itself says whose build folder it is.
const BUILDER: &str = "[target.builder]\nboundary='fixture'\nselection='opt-in'\nrunner='rust'\n\
                       target-dir='scratch/rust'\n";

/// The advice for the program in a project with the lines `config` more and with `files`.
fn advice(config: &str, files: &[(&str, &str)], redactor: &Redactor) -> String {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    fs::create_dir(&root).unwrap();
    let text = format!(
        "[boundary.fixture]\npaths=['**']\n\
         [target.a]\nboundary='fixture'\nrunner='command'\ncommand=['sh','check']\n\
         reads=['published/app']\n{config}"
    );
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), text)
        .unwrap();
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
    cargo_advice::program(&loaded, &repo, redactor, Path::new(PROGRAM), false).unwrap_or_default()
}

/// What a project adds, and the words that its advice has and lacks.
struct Row<'a> {
    why: &'a str,
    config: String,
    files: &'a [(&'a str, &'a str)],
    says: &'a [&'a str],
    never: &'a [&'a str],
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self {
            why: "",
            config: BUILDER.into(),
            files: &[],
            says: &[OWNER],
            never: &[".fastignore"],
        }
    }
}

fn check(rows: &[Row<'_>]) {
    for row in rows {
        let said = advice(&row.config, row.files, &Redactor::default());
        for words in row.says {
            assert!(said.contains(words), "{}: no {words:?} in {said}", row.why);
        }
        for words in row.never {
            assert!(!said.contains(words), "{}: {words:?} in {said}", row.why);
        }
    }
}

/// The builder, and a target that no run selects by itself, with these lines.
fn reader(lines: &str) -> String {
    format!("{BUILDER}[target.reader]\nboundary='fixture'\nselection='opt-in'\nrunner='command'\n{lines}\n")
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
            why: "a target reads its dep-info",
            config: reader("command=['sh','check']\nreads=['scratch/rust/debug/*.d']"),
            ..Row::default()
        },
        Row {
            why: "the project keeps it",
            files: &[(".fastignore", "!/scratch/rust/\n")],
            ..Row::default()
        },
        Row {
            why: "a target reads another program in it",
            config: reader("command=['sh','check']\nreads=['scratch/rust/release/tool']"),
            ..Row::default()
        },
        Row {
            why: "a target runs a program in it from the folder above",
            config: reader("cwd='scratch'\ncommand=['rust/release/tool']"),
            ..Row::default()
        },
        Row {
            why: "a target runs a program in it from a folder beside it",
            config: reader("cwd='scratch/tests'\ncommand=['../rust/release/tool']"),
            ..Row::default()
        },
    ]);
}

#[test]
fn a_changed_program_names_the_one_target_that_declares_its_folder() {
    let second = |dir: &str| {
        let second = "[target.second]\nboundary='fixture'\nselection='opt-in'\nrunner='rust'";
        format!("{BUILDER}{second}\ntarget-dir='{dir}'\n")
    };
    let nobody = |dir: &'static str| Row {
        why: dir,
        config: second(dir),
        says: &[],
        never: &["names as `target-dir`"],
        ..Row::default()
    };
    check(&[
        nobody("scratch/rust"),
        nobody("scratch"),
        nobody("scratch/rust/debug"),
        Row {
            why: "another build folder lies in it",
            config: second("scratch/rust/release"),
            ..Row::default()
        },
        Row {
            why: "a target reads the program",
            config: reader(&format!("command=['sh','check']\nreads=['{PROGRAM}']")),
            ..Row::default()
        },
        Row {
            why: "the project keeps the program",
            files: &[("scratch/.fastignore", "!/rust/debug/helper.wasm\n")],
            ..Row::default()
        },
    ]);
    let hidden = Redactor::from_vars([("ACCESS_TOKEN", "builder")]);
    let said = advice(BUILDER, &[], &hidden);
    assert!(said.contains("names as `target-dir`"), "{said}");
    assert!(!said.contains("builder"), "{said}");
}

/// A lint or typecheck unit finds its tool and its paths from its own root, also when no run
/// selects it.
#[test]
fn a_check_that_uses_the_build_folder_keeps_it_counted() {
    for (root, tool, operand, offer) in [
        (".", "scratch/rust/debug/oxlint", "src", false),
        ("scratch", "rust/debug/oxlint", "src", false),
        ("tools", "rust/debug/oxlint", "src", true),
        (".", "tools/oxlint", "./src", true),
        ("scratch", "oxlint", "./rust/debug", false),
    ] {
        let (tool_at, source) = (format!("{root}/{tool}"), format!("{root}/src/main.ts"));
        let says = [OWNER, LEAVE_OUT];
        check(&[Row {
            why: &format!("{root}, {tool}, {operand}"),
            config: format!(
                "{BUILDER}[target.javascript]\nboundary='fixture'\nrunner='oxlint'\nrung='lint'\n\
                 version='1.95.0'\nroot='{root}'\npaths=['{operand}']\nexecutable='{tool}'\n"
            ),
            files: &[(&tool_at, "tool"), (&source, "export {};")],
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
    cargo_advice::program(&loaded, &repo, &Redactor::default(), Path::new(PROGRAM), false)
        .unwrap_or_default()
}

#[test]
fn a_recipe_or_resource_reading_the_build_folder_keeps_it_counted() {
    let plain = yaml_advice(&[]);
    assert!(plain.contains(LEAVE_OUT), "baseline should offer fastignore: {plain}");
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
        assert!(said.contains("that `fixture.builder` names as `target-dir`"), "{why}: {said}");
        assert!(!said.contains(".fastignore"), "{why}: {said}");
    }
}
