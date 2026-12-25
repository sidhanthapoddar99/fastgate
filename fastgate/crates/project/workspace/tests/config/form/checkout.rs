//! `{project}` in the words of a command, a test tool's `flags` among them.

use super::Project;
use fastgate_workspace::config::ROOT_WORD;

const PY: &str = "language: python\npaths: [py/**]\nlint: false\nformat: false\ntypecheck: false\n\
     test:\n  unit: { args: { AT: '{project}/a' }, flags: ['-I{project}', '--at={AT}'] }\n";
const RS: &str = "language: rust\npaths: [rs/**]\nlint: false\nformat: false\n\
     test:\n  unit: { flags: ['--at={project}/log'] }\n";
const OWN: &str = "paths: [own/**]\ncustom:\n  \
     one: { type: test, args: { AT: '{project}/a' }, run: [x, '-I{project}', '--at={AT}'] }\n  \
     all: { type: check, each: ['own/*'], run: [x, '-I{project}', '{file}'] }\n";
const CARGO: &str =
    "[package]\nname = \"rs\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[workspace]\n";

/// The program gets the path. A key takes the text of the config, so a word such as `-I{project}`,
/// in which nothing shows that a path starts, keeps no other worktree from the pass.
#[test]
fn a_program_gets_the_path_of_the_checkout_and_a_key_the_word() {
    let project = Project::new(&[
        ("pytest.ini", ""),
        ("py/test_a.py", ""),
        ("rs/Cargo.toml", CARGO),
        ("rs/src/lib.rs", ""),
        ("own/a", ""),
        (".fastgate/boundaries/py.yaml", PY),
        (".fastgate/boundaries/rs.yaml", RS),
        (".fastgate/boundaries/own.yaml", OWN),
    ]);
    let loaded = project.loaded();
    let root = fastgate_base::path::canonical(&loaded.root).expect("a path");
    let root = root.to_str().expect("a plain path");
    for (name, texts) in [
        ("py.unit", &["-I{root}", "--at={root}/a"][..]),
        ("rs.unit", &["--at={root}/log"]),
        ("own.one", &["-I{root}", "--at={root}/a"]),
        ("own.all", &["-I{root}"]),
    ] {
        let kind = &loaded.config.runs[name].kind;
        let written = kind.written(&loaded.project.target[name].value, &loaded.root);
        for text in texts {
            let path = text.replace(ROOT_WORD, root);
            assert!(
                kind.arguments().any(|word| *word == path),
                "{name}: {kind:?}"
            );
            assert!(
                written.arguments().any(|word| word == text),
                "{name}: {written:?}"
            );
        }
        assert!(
            !written.arguments().any(|word| word.contains(root)),
            "{name}: {written:?}"
        );
    }
}

/// The model has a word of its own for the path, so the same text of a user would become the path.
#[test]
fn a_text_that_would_become_the_path_is_a_fault() {
    for line in ["run: [x, '{{root}}']", "run: [x], env: { A: '{{root}}' }"] {
        let own = format!("paths: [own/**]\ncustom:\n  one: {{ type: test, {line} }}\n");
        let faults = Project::new(&[(".fastgate/boundaries/own.yaml", &own)]).faults();
        let why = "cannot tell the plain text `{root}`";
        assert!(
            faults.len() == 1 && faults[0].contains(why),
            "{line}: {faults:?}"
        );
    }
}
