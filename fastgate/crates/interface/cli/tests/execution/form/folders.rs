//! A folder in `paths` and `reads`, with and without a `/` at its end: an edit below it brings its
//! check back, and a person reads the name as it was written.

use super::Project;
use super::wrong_green::{ALL, each_edit_is_seen};

/// A boundary of `paths` whose check is red as soon as a file below `folder` says `bad`.
fn boundary(paths: &str, name: &str, reads: &str) -> String {
    format!(
        "paths: [{paths}, tools/{name}.sh]\ncustom:\n  \
         t: {{ type: test, run: [sh, tools/{name}.sh], reads: [{reads}] }}\n"
    )
}

fn project() -> Project {
    let lanes = [
        ("plain", "a/one", ""),
        ("slash", "a/one/", ""),
        ("dotted", "b/My.App", ""),
        ("less", "a/one, '!a/one/gen'", ""),
        ("less-slash", "a/one, '!a/one/gen/'", ""),
        ("reads", "c", "conf"),
        ("reads-slash", "c", "conf/"),
    ];
    let folder = |name: &str| match name {
        "dotted" => "b",
        "reads" | "reads-slash" => "conf",
        _ => "a/one",
    };
    let mut files = vec![
        (".fastgate/fastgate.yaml".to_owned(), ALL.to_owned()),
        ("a/one/deep/x".to_owned(), "ok\n".to_owned()),
        ("a/one/gen/x".to_owned(), "ok\n".to_owned()),
        ("b/My.App/deep/x".to_owned(), "ok\n".to_owned()),
        ("c/x".to_owned(), "ok\n".to_owned()),
        ("conf/deep/x".to_owned(), "ok\n".to_owned()),
    ];
    for (name, paths, reads) in lanes {
        let lane = boundary(paths, name, reads);
        files.push((format!(".fastgate/boundaries/{name}.yaml"), lane));
        let script = format!("[ -e {0} ] && ! grep -rqx bad {0}\n", folder(name));
        files.push((format!("tools/{name}.sh"), script));
    }
    let files = files.iter().map(|(path, text)| (&**path, &**text));
    Project::new(&files.collect::<Vec<_>>())
}

#[test]
fn an_edit_below_a_folder_that_a_list_names_brings_its_check_back() {
    let project = project();
    let all: &[&str] = &["less-slash.t", "less.t", "plain.t", "slash.t"];
    each_edit_is_seen(
        &project,
        &[
            ("below `paths`", "a/one/deep/x", "bad\n", all),
            ("a new file below `paths`", "a/one/new/y", "bad\n", all),
            (
                "left out by `!`",
                "a/one/gen/x",
                "bad\n",
                &["plain.t", "slash.t"],
            ),
            (
                "a name with a dot",
                "b/My.App/deep/x",
                "bad\n",
                &["dotted.t"],
            ),
            (
                "below `reads`",
                "conf/deep/x",
                "bad\n",
                &["reads-slash.t", "reads.t"],
            ),
        ],
    );
    let (report, _) = project.ask(&["run"]);
    for target in report["targets"].as_array().expect("targets") {
        assert_eq!(target["cache"]["state"], "reused", "{target:#}");
    }
    // A folder that is gone was a folder all the same.
    std::fs::remove_dir_all(project.root().join("b")).expect("removed");
    let (report, exit) = project.ask(&["run", "--delta", "HEAD"]);
    assert_eq!(exit, 1, "{report:#}");
    assert!(report.to_string().contains("dotted.t"), "{report:#}");
}

#[test]
fn a_person_reads_the_name_of_a_folder_as_it_was_written() {
    let project = project();
    project.write(
        ".fastgate/boundaries/nowhere.yaml",
        "paths: [not/there]\ncustom: { t: { type: test, run: ['true'], reads: [] } }\n",
    );
    project.commit("a folder that is not there");
    project.write("a/one/deep/x", "still ok\n");
    for (words, said) in [
        (&["config", "explain", "plain.paths"][..], "a/one"),
        (&["config", "explain", "slash.paths"], "a/one/"),
        (&["plan", "--changed", "HEAD"], "\"a/one\""),
        (
            &["check"],
            "boundary `nowhere` (not/there) matches no tracked file",
        ),
    ] {
        let report = project.ask(words).0.to_string();
        assert!(report.contains(said), "{words:?}: {report}");
        assert!(!report.contains("/**"), "{words:?}: {report}");
    }
}
