//! Every live error code is one that some code raises. A code that nothing raises any more belongs
//! to the retired numbers, because `fastgate explain` and the skill would promise a message that
//! never comes.
//! The check reads the sources by name: a code counts as raised where the program names it, so a
//! test that names it does not keep it alive.

use regex::Regex;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// A code by the module that holds it and the name of its constant.
type Name = (String, String);

#[test]
fn a_code_that_nothing_raises_is_a_retired_one() {
    let folder = crates().join("shared/diag/src/codes");
    let mut sources = Vec::new();
    rust_files(&crates(), &mut sources);
    sources.retain(|path| !path.starts_with(&folder));
    assert!(sources.len() > 500, "found {} sources", sources.len());

    let mut raised = BTreeSet::new();
    for path in &sources {
        raised.extend(named(&program(&read(path))));
    }
    let mut ids = BTreeSet::new();
    let mut silent = Vec::new();
    for (area, name, id) in defined(&folder) {
        if !raised.contains(&(area.clone(), name.clone())) {
            silent.push(format!("{id} {area}::{name}"));
        }
        ids.insert(id);
    }
    let live = fastgate_diag::codes::all();
    let live: BTreeSet<String> = live.iter().map(|code| code.id.to_owned()).collect();
    assert_eq!(ids, live, "the check reads every live code");
    assert!(
        silent.is_empty(),
        "nothing raises these, so move each to the retired numbers in \
         crates/shared/diag/src/codes/retired.rs and take it out of the skill:\n  {}",
        silent.join("\n  ")
    );
}

#[test]
fn a_code_counts_where_the_program_names_it() {
    let raised = |text: &str| named(&program(text)).contains(&("run".into(), "STOPPED".into()));
    for text in [
        "Diagnostic::error(&codes::run::STOPPED, why)",
        "use fastgate_diag::{Diagnostic, codes::run::STOPPED};",
        "use fastgate_diag::codes::{config, run::{OTHER, STOPPED}};",
        "use fastgate_diag::codes::run as code;\nfail(&code::STOPPED)",
        "use fastgate_diag::codes::run::{self as code, OTHER};\nfail(&code::STOPPED)",
    ] {
        assert!(raised(text), "{text}");
    }
    for text in [
        "fail(&codes::run::STOPPED_LATE)",
        "fail(&codes::config::STOPPED)",
        "// It was `run::STOPPED`.\nfail(&codes::run::OTHER)",
        "fail(&codes::run::OTHER)\n#[cfg(test)]\nmod tests {\n    use codes::run::STOPPED;\n}",
    ] {
        assert!(!raised(text), "{text}");
    }
}

/// Each code that a module of codes defines: the module, the constant and the number.
fn defined(folder: &Path) -> Vec<(String, String, String)> {
    let constant = regex(r#"const (\w+): Code = Code \{\s*id: "(FG\d+)""#);
    let mut files = Vec::new();
    rust_files(folder, &mut files);
    let mut found = Vec::new();
    for path in files {
        let area = path.file_stem().expect("a module").to_string_lossy();
        if area == "retired" {
            continue;
        }
        for one in constant.captures_iter(&read(&path)) {
            found.push((area.to_string(), one[1].to_owned(), one[2].to_owned()));
        }
    }
    found
}

/// What stands behind the name of a module in `text`, for each module: `run::STOPPED` and
/// `run::{STOPPED, OTHER}` name codes of `run`, also through another name that the file gives it.
fn named(text: &str) -> BTreeSet<Name> {
    let renamed = regex(r"\b([a-z_]+)(?:::\{self)? as ([a-z_]+)\b");
    let renamed: Vec<_> = renamed
        .captures_iter(text)
        .map(|one| (one[1].to_owned(), one[2].to_owned()))
        .collect();
    let word = regex(r"\w+");
    let mut names = BTreeSet::new();
    // A list may stand in the list of another module, so each form is looked for by itself.
    for form in [r"\b([a-z_]+)::([A-Z]\w*)", r"\b([a-z_]+)::\{([^{}]*)\}"] {
        for one in regex(form).captures_iter(text) {
            let given = &one[1];
            let real = renamed.iter().filter(|(_, other)| other == given);
            let modules = real.map(|(module, _)| module.as_str()).chain([given]);
            for module in modules {
                let words = word.find_iter(&one[2]);
                names.extend(words.map(|name| (module.to_owned(), name.as_str().to_owned())));
            }
        }
    }
    names
}

/// The part of a source that is in the program: no comments, and no tests at its end.
fn program(text: &str) -> String {
    let end = text.find("#[cfg(test)]\nmod tests {");
    let comment = regex(r"//[^\n]*");
    let text = &text[..end.unwrap_or(text.len())];
    comment.replace_all(text, "").into_owned()
}

/// Every Rust file below `folder` that is no test.
fn rust_files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap_or_else(|e| panic!("{folder:?}: {e}")) {
        let path = entry.expect("an entry").path();
        let name = path.file_name().expect("a name").to_string_lossy();
        if path.is_dir() {
            if name != "tests" {
                rust_files(&path, found);
            }
        } else if name.ends_with(".rs")
            && !matches!(&*name, "tests.rs" | "testing.rs")
            && !name.ends_with("_tests.rs")
        {
            found.push(path);
        }
    }
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a pattern")
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

fn crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
