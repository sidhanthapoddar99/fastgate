//! `only` and `except`: which Rust tests a group has, and which `flags` they get.

use super::{Project, lock, package};

/// Every test and doctest notes its own name.
const LIB: &str = r##"/// ```
/// app::note("doc of parse_all");
/// ```
pub fn parse_all() {}
/// ```
/// app::note("doc of write_all");
/// ```
pub fn write_all() {}
pub fn note(name: &str) {
    use std::io::Write;
    let log = std::fs::OpenOptions::new().create(true).append(true).open("NOTES/log");
    log.unwrap().write_all(format!("{name}\n").as_bytes()).unwrap();
}
#[cfg(test)]
mod api {
    #[test] fn one() { crate::note("api::one") }
    #[test] fn one_slow() { crate::note("api::one_slow") }
}
#[cfg(test)]
mod db {
    #[test] fn one() { crate::note("db::one") }
    #[test] fn parse() { crate::note("db::parse") }
    #[test] fn six() { crate::note("db::six") }
}
#[cfg(test)]
mod web_api {
    #[test] fn two() {
        crate::note("web_api::two");
        assert!(std::env::args().any(|word| word == "--test"));
    }
}
"##;

#[test]
fn a_group_has_the_tests_that_its_entries_pick_and_none_that_they_leave_out() {
    let groups = "language: rust\npaths: [app/**]\nlint: false\nformat: false\n\
                  typecheck: false\ncase-limit: 2m\ntest:\n  \
                  picks: { only: [\"api::\", parse, six, two], except: [slow, \"web_api::\"] }\n  \
                  rest:\n    except: [\"api::\", parse]\n    \
                  flags: [--test]\n  \
                  none: { only: [absent, gone] }\n  \
                  moved: { only: [\"api::\", \"gone::\"] }\n";
    let project = Project::new(&[
        ("app/Cargo.toml", &package("app")),
        ("app/Cargo.lock", &lock("app")),
        ("app/src/lib.rs", LIB),
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/app.yaml", groups),
    ]);
    let noted = |words: &[&str]| {
        let (report, exit) = project.ask(&[&["run"], words].concat());
        let mut noted = project.noted();
        noted.sort();
        (noted, exit, report)
    };
    let picks = ["api::one", "db::parse", "db::six"];
    let rest = ["db::one", "db::six", "doc of write_all", "web_api::two"];
    for (words, tests) in [
        (&["app.picks"][..], &picks[..]),
        (&["app.rest"], &rest),
        // The next run has its pass, and a filter picks among the group's own tests.
        (&["app.rest"], &[]),
        (&["app.rest", "--no-cache", "--filter", "one"], &rest[..1]),
    ] {
        let (noted, exit, report) = noted(words);
        assert_eq!(
            (noted, exit),
            (tests.iter().map(|at| (*at).to_owned()).collect(), 0),
            "{words:?}: {report:#}"
        );
    }
    for (group, told, why) in [
        ("app.none", 1, "it selected no test case"),
        ("app.moved", 3, "`gone::`"),
    ] {
        let (noted, exit, report) = noted(&[group]);
        assert_eq!((noted, exit), (vec![], told), "{group}: {report:#}");
        assert!(report.to_string().contains(why), "{group}: {report:#}");
    }
}
