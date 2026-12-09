//! Included files: their order, their globs, and that they stay inside the project root.

use crate::config::common::*;
use fastgate_diag::Severity;
use fastgate_workspace::config::LayerKind;
use fastgate_workspace::select::RuleAction;
#[cfg(unix)]
use fastgate_workspace::select::Tier;
use std::path::Path;

#[test]
fn includes_merge_in_path_order_and_their_rules_follow_the_project_files() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!(
                    "[project]\ninclude = [\"fastgate.d/*.toml\"]\n[[rule]]\npaths = [\"main/**\"]\nowner = \"t\"\n{TARGET}"
                ),
            ),
            (
                "fastgate.d/b.toml",
                "[[rule]]\npaths = [\"b/**\"]\nignore = true\n",
            ),
            (
                "fastgate.d/a.toml",
                "[[rule]]\npaths = [\"a/**\"]\nowner = \"u\"\n[target.u]\nrunner = \"command\"\ncommand = [\"u\"]\n",
            ),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    let globs: Vec<_> = l
        .config
        .model
        .rules
        .iter()
        .map(|r| r.paths[0].glob.as_str())
        .collect();
    assert_eq!(globs, ["main/**", "a/**", "b/**"]);
    let a = &l.config.model.rules[1];
    assert_eq!(a.source.file, Path::new("fastgate.d/a.toml"));
    // A rule's key is its place in its own file, not in the joined list.
    assert_eq!(a.source.key.as_deref(), Some("rule[0]"));
    assert_eq!(
        l.config.model.targets["u"].source.file,
        Path::new("fastgate.d/a.toml")
    );
    assert_eq!(l.config.model.rules[2].action, RuleAction::Ignore);
}

#[test]
fn a_glob_observes_directories_with_no_matches_and_refuses_a_removed_match() {
    use std::time::{Duration, Instant};

    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!("[project]\ninclude = [\"parts/**/*.toml\"]\n{TARGET}"),
            ),
            ("parts/empty/notes.txt", ""),
            ("parts/input.toml", ""),
        ],
        &[],
    );
    let load = || s.load(&[], &[]).unwrap().include_globs.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let initial = load();
    assert!(initial.recheck(deadline));

    std::fs::write(s.project.path().join("parts/empty/other.txt"), "").unwrap();
    assert!(
        !initial.recheck(deadline),
        "a visited directory's listing changed"
    );
    let refreshed = load();
    assert!(refreshed.recheck(deadline));
    std::fs::remove_file(s.project.path().join("parts/input.toml")).unwrap();
    assert!(!refreshed.recheck(deadline), "a match went away");
}

#[test]
fn a_key_in_two_project_files_and_project_in_an_include_are_errors() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!(
                    "[project]\ninclude = [\"more.toml\"]\n[defaults]\ntier = \"fast\"\n{TARGET}"
                ),
            ),
            (
                "more.toml",
                "[project]\nid = \"x\"\n[defaults]\ntier = \"heavy\"\n",
            ),
        ],
        &[],
    );
    let err = s.load(&[], &[]).expect_err("two faults");
    let got: Vec<_> = err
        .iter()
        .map(|d| {
            (
                d.code.id,
                d.location.as_ref().map(|l| (l.file.clone(), l.line)),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("FG2018", Some(("more.toml".into(), Some(1)))),
            ("FG2019", Some(("more.toml".into(), Some(4))))
        ],
        "a refused `project` is left out, and the rest of the include still merges"
    );
    std::fs::write(
        s.project.path().join("more.toml"),
        "[defaults]\ntier = \"heavy\"\n",
    )
    .expect("write");
    let err = s.load(&[], &[]).expect_err("set twice");
    assert_eq!(err[0].code.id, "FG2019");
    let loc = err[0].location.as_ref().expect("located");
    assert_eq!(
        (loc.file.as_path(), loc.line),
        (Path::new("more.toml"), Some(2))
    );
    assert_eq!(err[0].notes[0], "first set at fastgate.toml:4:8");
}

#[test]
fn include_globs_are_checked() {
    for (glob, code) in [
        ("../outside.toml", "FG2017"),
        ("/etc/x.toml", "FG2017"),
        ("missing.toml", "FG2017"),
        ("*.toml", "FG2017"),
        ("[", "FG2017"),
    ] {
        let s = Setup::new(
            &[(
                "fastgate.toml",
                &format!("[project]\ninclude = [{glob:?}]\n{TARGET}"),
            )],
            &[],
        );
        let err = s.load(&[], &[]).expect_err(glob);
        assert_eq!(err[0].code.id, code, "{glob}");
        assert_eq!(
            err[0].location.as_ref().and_then(|l| l.line),
            Some(2),
            "{glob}"
        );
    }
    let s = Setup::new(
        &[(
            "fastgate.toml",
            &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
        )],
        &[],
    );
    let l = s.load(&[], &[]).expect("an empty glob only warns");
    assert_eq!(l.warnings.len(), 1);
    assert_eq!(
        (l.warnings[0].code.id, l.warnings[0].severity),
        ("FG2021", Severity::Warning)
    );
}

#[cfg(unix)]
#[test]
fn an_include_may_not_reach_outside_the_root_through_a_link() {
    let outside = tempfile::tempdir().expect("temp");
    std::fs::write(
        outside.path().join("evil.toml"),
        "[defaults]\ntier = \"heavy\"\n",
    )
    .expect("write");
    let s = Setup::new(
        &[(
            "fastgate.toml",
            &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
        )],
        &[],
    );
    let parts = s.project.path().join("parts");
    std::fs::create_dir(&parts).expect("mkdir");
    std::os::unix::fs::symlink(outside.path().join("evil.toml"), parts.join("a.toml"))
        .expect("link");
    let err = s.load(&[], &[]).expect_err("outside");
    assert_eq!(err[0].code.id, "FG2017");
    assert!(
        err[0].cause.contains("outside the project root"),
        "{}",
        err[0].cause
    );

    // A link back to the project file is the project file, not a second part.
    std::fs::remove_file(parts.join("a.toml")).expect("rm");
    std::os::unix::fs::symlink(s.project.path().join("fastgate.toml"), parts.join("a.toml"))
        .expect("link");
    let err = s.load(&[], &[]).expect_err("itself");
    assert!(
        err[0].cause.contains("the project file itself"),
        "{}",
        err[0].cause
    );

    // Two paths to one part merge it once: the first in path order stays.
    std::fs::remove_file(parts.join("a.toml")).expect("rm");
    std::fs::write(parts.join("b.toml"), "[defaults]\ntier = \"heavy\"\n").expect("write");
    std::os::unix::fs::symlink(parts.join("b.toml"), parts.join("a.toml")).expect("link");
    let l = s.load(&[], &[]).expect("one part, once");
    assert_eq!(l.config.tier, Tier::Heavy);
    assert_eq!(
        l.layers
            .iter()
            .filter(|x| x.kind == LayerKind::Include)
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_include_folder_is_an_error() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
            ),
            ("parts/a.toml", "[defaults]\ntier = \"heavy\"\n"),
        ],
        &[],
    );
    let parts = s.project.path().join("parts");
    std::fs::set_permissions(&parts, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let readable = std::fs::read_dir(&parts).is_ok();
    let result = s.load(&[], &[]);
    std::fs::set_permissions(&parts, std::fs::Permissions::from_mode(0o755)).expect("chmod back");
    if readable {
        return; // Running as root: permissions do not stop reading, so there is nothing to test.
    }
    let err = result.expect_err("unreadable");
    assert_eq!(err[0].code.id, "FG2017");
    assert!(
        err[0].cause.contains("could not be read"),
        "{}",
        err[0].cause
    );
}

#[test]
fn a_fault_in_an_included_rule_names_its_place_in_that_file() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!(
                    "[project]\ninclude = [\"part.toml\"]\n[[rule]]\npaths = [\"a/**\"]\nowner = \"t\"\n{TARGET}"
                ),
            ),
            ("part.toml", "[[rule]]\npaths = \"b/**\"\nowner = \"t\"\n"),
        ],
        &[],
    );
    let err = s.load(&[], &[]).expect_err("bad paths");
    let loc = err[0].location.as_ref().expect("located");
    assert_eq!(
        (err[0].code.id, loc.file.as_path(), loc.key.as_deref()),
        ("FG2011", Path::new("part.toml"), Some("rule[0].paths"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_keeps_its_value_and_its_exact_path() {
    use std::os::unix::ffi::OsStrExt;
    let bad = std::ffi::OsStr::from_bytes(b"b\xff.toml");
    let heavy = "[defaults]\ntier = \"heavy\"\n";
    let s = Setup::new(
        &[(
            "fastgate.toml",
            &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
        )],
        &[],
    );
    std::fs::create_dir(s.project.path().join("parts")).expect("mkdir");
    std::fs::write(s.project.path().join("parts").join(bad), heavy).expect("write");
    let l = s
        .load(&[], &[])
        .expect("an include named in any bytes loads");
    assert_eq!(l.config.tier, Tier::Heavy);
    assert_eq!(
        l.project.defaults.tier.source.file(),
        Some(Path::new("parts").join(bad).as_path())
    );

    // A home folder named in any bytes, too.
    let home = s.home.path().join(std::ffi::OsStr::from_bytes(b"h\xff"));
    write(&home, &[("fastgate.toml", "[defaults]\nbudget = \"5s\"\n")]);
    let mut options = s.options(&[], &[]);
    options.home = Some(home);
    let l = fastgate_workspace::config::load(&options).expect("loads");
    assert_eq!(l.config.budget, std::time::Duration::from_secs(5));
}

#[test]
fn absolute_includes_merge_in_path_order_with_an_external_source() {
    let outside = tempfile::tempdir().expect("external include root");
    write(
        outside.path(),
        &[
            ("b.toml", "[[rule]]\npaths = [\"b/**\"]\nignore = true\n"),
            ("a.toml", "[[rule]]\npaths = [\"a/**\"]\nignore = true\n"),
        ],
    );
    let pattern = format!("{}/*.toml", outside.path().display());
    let project = format!("[project]\ninclude = [{pattern:?}]\n{TARGET}");
    let s = Setup::new(&[("fastgate.toml", &project)], &[]);
    let loaded = s.load(&[], &[]).expect("external glob");
    let files: Vec<_> = loaded
        .layers
        .iter()
        .filter(|layer| layer.kind == LayerKind::Include)
        .map(|layer| layer.file.clone().expect("include file"))
        .collect();
    assert_eq!(
        files,
        [outside.path().join("a.toml"), outside.path().join("b.toml")]
    );
}

#[cfg(unix)]
#[test]
fn external_include_globs_may_not_follow_a_file_link_beyond_their_folder() {
    let outside = tempfile::tempdir().expect("external include root");
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!(
                    "[project]\ninclude = [\"{}/*.toml\"]\n{TARGET}",
                    outside.path().display()
                ),
            ),
            ("part.toml", "[defaults]\nbudget = \"3s\"\n"),
        ],
        &[],
    );
    std::os::unix::fs::symlink(
        s.project.path().join("part.toml"),
        outside.path().join("outside.toml"),
    )
    .expect("link");
    let faults = s
        .load(&[], &[])
        .expect_err("outside the named include folder");
    assert!(faults.iter().any(|fault| fault.code.id == "FG2017"));
}

#[cfg(unix)]
#[test]
fn a_glob_refuses_each_matching_special_file_even_beside_a_regular_include() {
    let p = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}"),
            ),
            ("parts/valid.toml", "# a regular matching file\n"),
        ],
        &[],
    );
    let parts = p.project.path().join("parts");
    let fifo = parts.join("pipe.toml");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    std::os::unix::fs::symlink(&fifo, parts.join("linked.toml")).expect("matching FIFO link");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(parts.join("unmatched"))
            .status()
            .unwrap()
            .success()
    );

    let errors = p
        .load(&[], &[])
        .expect_err("part of the include would be lost");
    for path in ["parts/pipe.toml", "parts/linked.toml"] {
        assert!(
            errors.iter().any(|d| {
                d.cause.contains(path)
                    && d.cause.contains("regular configuration file")
                    && d.location.as_ref().and_then(|loc| loc.key.as_deref())
                        == Some("project.include[0]")
            }),
            "{errors:?}"
        );
    }
    assert!(errors.iter().all(|d| !d.cause.contains("unmatched")));
}
