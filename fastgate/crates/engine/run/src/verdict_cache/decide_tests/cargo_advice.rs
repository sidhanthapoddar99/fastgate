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
const OWNER: &str = "declared as target-dir by `builder`";
const LEAVE_OUT: &str = "add `/rust/` to `scratch/.fastignore`";
/// A target that no run selects by itself says whose build folder it is.
const BUILDER: &str = "[target.builder]\nboundary='fixture'\nselection='opt-in'\nrunner='rust'\n\
                       target-dir='scratch/rust'\n";

/// The advice for `moved` in a project with the lines `config` more and with `files`.
fn advice(config: &str, files: &[(&str, &str)], moved: &str, redactor: &Redactor) -> String {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("prepare", "true\n");
    let text = format!(
        "[boundary.fixture]\npaths=['**']\n[step.stage]\ncommand=['sh','prepare']\n\
         [target.a]\nboundary='fixture'\nrunner='command'\ncommand=['sh','check']\n\
         needs=['stage']\nreads=['published/app']\n{config}"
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
    let loaded = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    let repo = Repo::open(&root).unwrap();
    let (outcome, project) = (PreparationOutcome::Retried, Some((&loaded, &repo)));
    preparation_note::change("stage", outcome, [moved.into()], 0, redactor, project).remedy
}

/// What a project adds, the file that moved in it, and the words that its advice has and lacks.
struct Row<'a> {
    why: &'a str,
    config: String,
    files: &'a [(&'a str, &'a str)],
    moved: &'a str,
    says: &'a [&'a str],
    never: &'a [&'a str],
}

impl Default for Row<'_> {
    fn default() -> Self {
        Self {
            why: "",
            config: String::new(),
            files: &[],
            moved: DEP,
            says: &[DEP_INFO],
            never: &[".fastignore"],
        }
    }
}

fn check(rows: &[Row<'_>]) {
    for row in rows {
        let said = advice(&row.config, row.files, row.moved, &Redactor::default());
        for words in row.says {
            assert!(said.contains(words), "{}: no {words:?} in {said}", row.why);
        }
        for words in row.never {
            assert!(!said.contains(words), "{}: {words:?} in {said}", row.why);
        }
    }
}

/// A target that no run selects by itself, with these lines.
fn reader(lines: &str) -> String {
    format!("[target.reader]\nboundary='fixture'\nselection='opt-in'\nrunner='command'\n{lines}\n")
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
            why: "a step reads its dep-info",
            config: format!("[step.other]\ncommand=['true']\ninputs=['{DEP}']\n"),
            ..Row::default()
        },
        Row {
            why: "a target reads a program in it",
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
        Row {
            why: "another tool's cache",
            files: &[(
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
fn a_changed_program_names_the_one_target_that_declares_its_folder() {
    let second = |dir: &str| {
        let second = "[target.second]\nboundary='fixture'\nselection='opt-in'\nrunner='rust'";
        format!("{BUILDER}{second}\ntarget-dir='{dir}'\n")
    };
    let nobody = |dir: &'static str| Row {
        why: dir,
        config: second(dir),
        moved: PROGRAM,
        says: &[],
        never: &["declared as target-dir"],
        ..Row::default()
    };
    let program = || Row {
        config: BUILDER.into(),
        moved: PROGRAM,
        says: &[OWNER],
        ..Row::default()
    };
    check(&[
        Row {
            why: "one target declares it",
            says: &[OWNER, PROGRAM, "`needs`", "`reads`", LEAVE_OUT],
            never: &["written by"],
            ..program()
        },
        nobody("scratch/rust"),
        nobody("scratch"),
        nobody("scratch/rust/debug"),
        Row {
            why: "another build folder lies in it",
            config: second("scratch/rust/release"),
            ..program()
        },
        Row {
            why: "a target reads the program",
            config: BUILDER.to_owned()
                + &reader(&format!("command=['sh','check']\nreads=['{PROGRAM}']")),
            ..program()
        },
        Row {
            why: "the project keeps the program",
            files: &[("scratch/.fastignore", "!/rust/debug/helper.wasm\n")],
            ..program()
        },
    ]);
    let hidden = Redactor::from_vars([("ACCESS_TOKEN", "builder")]);
    let said = advice(BUILDER, &[], PROGRAM, &hidden);
    assert!(said.contains("declared as target-dir by"), "{said}");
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
            moved: PROGRAM,
            says: &says[..1 + usize::from(offer)],
            never: if offer { &[] } else { &[".fastignore"] },
        }]);
    }
}
