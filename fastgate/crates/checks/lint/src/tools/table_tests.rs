//! Each tool's command line, exit codes and version record, read through the tables.

use crate::tool::{Argv, Exit, meaning, version_in};
use fastgate_workspace::check::Tool;

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

#[test]
fn a_checks_own_words_and_the_thread_limit_come_after_the_projects() {
    let a = Argv::new(Tool::Ruff, 3).expect("ruff checks");
    let w = a.words(&s(&["--line-length", "90"]), &s(&["pkg"]));
    assert_eq!(
        w,
        s(&[
            "check",
            "--output-format",
            "json",
            "--verbose",
            "--line-length",
            "90",
            "--no-fix",
            "--no-fix-only",
            "--no-cache",
            "--force-exclude",
            "--extend-select=E902",
            "pkg"
        ])
    );
    assert_eq!(a.env, [("RAYON_NUM_THREADS".to_owned(), "3".to_owned())]);
}

/// Each tool's whole check. A check must leave the checkout as it found it, so no line here holds a
/// flag that writes.
#[test]
fn a_check_never_writes_and_mypys_cache_changes_only_its_own_words() {
    #[cfg(unix)]
    const MYPY: &str = "-O json -v --no-incremental --cache-dir=/dev/null --junit-xml=";
    #[cfg(windows)]
    const MYPY: &str = "-O json -v --no-incremental --cache-dir=NUL --junit-xml=";
    let check = |tool| Argv::new(tool, 2).expect("the tool checks");
    let pair = |name: &str| vec![(name.to_owned(), "2".to_owned())];
    for (tool, line, env) in [
        (
            Tool::Ruff,
            "check --output-format json --verbose --no-fix --no-fix-only --no-cache --force-exclude \
             --extend-select=E902",
            pair("RAYON_NUM_THREADS"),
        ),
        (Tool::Mypy, MYPY, vec![]),
        (
            Tool::Ty,
            "check --output-format sarif --no-progress --color never -vv --error-on-warning",
            pair("TY_MAX_PARALLELISM"),
        ),
        (
            Tool::Tsc,
            "--pretty false --noEmit --incremental false --noCheck false --listFiles --checkers 2",
            pair("GOMAXPROCS"),
        ),
        (Tool::Oxlint, "-f json --threads 2", vec![]),
        (Tool::Oxfmt, "--check --threads 2", vec![]),
    ] {
        let argv = check(tool);
        assert_eq!(argv.words(&[], &[]).join(" "), line);
        assert_eq!(argv.env, env, "{tool:?}");
    }
    let mut argv = check(Tool::Mypy);
    super::python::mypy_cache::turn_on(&mut argv, "home");
    let line = "-O json -v --incremental --cache-dir=home --junit-xml=";
    assert_eq!(argv.words(&[], &[]).join(" "), line);
}

#[test]
fn each_tool_reads_its_own_codes() {
    assert_eq!(meaning(Tool::Ruff, 2), Exit::Other, "a config error");
    assert_eq!(meaning(Tool::Mypy, 2), Exit::Findings, "a syntax error");
    assert_eq!(meaning(Tool::Tsc, 2), Exit::Findings);
    assert_eq!(meaning(Tool::Tsc, 3), Exit::Other, "an invalid project");
    assert_eq!(meaning(Tool::Oxlint, 2), Exit::Other);
    for t in Tool::ALL {
        assert_eq!(meaning(t, 0), Exit::Clean);
        if t != Tool::Clippy {
            assert_eq!(meaning(t, 101), Exit::Other, "{t:?}");
        }
    }
}

#[test]
fn each_tool_prints_its_version_its_own_way() {
    assert_eq!(version_in(Tool::Ruff, "ruff 0.17.6\n"), Ok("0.17.6".into()));
    assert_eq!(version_in(Tool::Ty, "ty 1.0.0\n"), Ok("1.0.0".into()));
    assert_eq!(
        version_in(Tool::Mypy, "mypy 2.4.1 (compiled: yes)\n"),
        Ok("2.4.1".into())
    );
    assert_eq!(
        version_in(Tool::Oxlint, "Version: 1.95.0\n\n"),
        Ok("1.95.0".into())
    );
    assert_eq!(version_in(Tool::Tsc, "Version 7.0.2"), Ok("7.0.2".into()));
    assert_eq!(
        version_in(Tool::Oxfmt, "Version: 1.2.0-rc.1"),
        Ok("1.2.0-rc.1".into())
    );
}

#[test]
fn a_banner_another_version_or_a_bare_number_is_refused() {
    assert!(version_in(Tool::Ruff, "0.17.6 wrapper\nruff 0.11.0\n").is_err());
    assert!(version_in(Tool::Ruff, "0.17.6\n").is_err());
    assert!(version_in(Tool::Oxlint, "Version: 1.95.0 (bun 1.3)").is_err());
    assert!(version_in(Tool::Tsc, "").is_err());
}

/// The configs and plugins of these tools can lead to any file. One that no longer counts them all
/// needs a test for each kind of file that still ends its pass.
#[test]
fn every_file_and_what_git_ignores_count_for_the_fast_linters() {
    for tool in [Tool::Ruff, Tool::Oxlint, Tool::Oxfmt] {
        let reads = super::pass_reads(tool).expect("its pass is kept");
        assert!(reads.every && reads.git_ignores, "{tool:?}");
    }
}
