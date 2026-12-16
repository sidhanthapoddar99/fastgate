//! `rewrites`: the files a target writes again during its run, each named exactly or by a glob,
//! set on the target or on its boundary.

use crate::config::common::*;
use fastgate_workspace::select::{Changes, select};

/// Two lanes, each with one target. `extra` is added to the table of `t`, the target of `own`.
fn project(own: &str, extra: &str) -> String {
    format!(
        "[boundary.own]\npaths = ['a/**']\n{own}[boundary.other]\npaths = ['b/**']\n\
         [target.u]\nboundary = 'other'\nrunner = 'command'\ncommand = ['true']\n\
         [target.t]\nboundary = 'own'\nrunner = 'command'\ncommand = ['true']\n{extra}"
    )
}

fn load_project(
    text: &str,
) -> Result<fastgate_workspace::config::Loaded, Vec<fastgate_diag::Diagnostic>> {
    Setup::new(&[("fastgate.toml", text)], &[]).load(&[], &[])
}

/// The names of the targets that a change of `path` selects.
fn selected(loaded: &fastgate_workspace::config::Loaded, path: &str) -> Vec<String> {
    let changes = Changes {
        paths: vec![path.to_owned()],
        ..Changes::default()
    };
    let plan = select(&loaded.compiled, &changes).expect("selection succeeds");
    plan.run_names().map(str::to_owned).collect()
}

#[test]
fn a_target_takes_rewrites_from_its_own_table_or_from_its_boundary() {
    for (own, extra) in [
        ("", "rewrites = ['b/data.txt']\n"),
        ("rewrites = ['b/data.txt']\n", ""),
    ] {
        let loaded = load_project(&project(own, extra)).expect("loads");
        let named: Vec<_> = loaded.project.target["t"]
            .value
            .rewrites
            .iter()
            .map(|path| path.value.as_str())
            .collect();
        assert_eq!(named, ["b/data.txt"], "{own}{extra}");
        // The file lies in another lane, and its edit still selects the target that writes it.
        assert_eq!(selected(&loaded, "b/data.txt"), ["t", "u"], "{own}{extra}");
    }
    let loaded = load_project(&project("", "")).expect("loads");
    assert_eq!(selected(&loaded, "b/data.txt"), ["u"]);
}

/// The `rewrites` line holding `value`, written as a TOML string that keeps every character.
fn rewrites(value: &str) -> String {
    let quoted = serde_json::to_string(value).expect("a string");
    format!("rewrites = [{quoted}]\n")
}

#[test]
fn a_rewrites_value_is_a_file_or_a_glob_of_the_project() {
    for (glob, path) in [
        ("b/*.txt", "b/a.txt"),
        ("b/**", "b/c/a.txt"),
        ("b/**/data.txt", "b/c/data.txt"),
        ("b/data?.txt", "b/data1.txt"),
        ("b/[ab].txt", "b/a.txt"),
        ("b/{a,b}.txt", "b/b.txt"),
    ] {
        for (own, extra) in [
            (String::new(), rewrites(glob)),
            (rewrites(glob), String::new()),
        ] {
            let loaded = load_project(&project(&own, &extra)).expect(glob);
            // An edit to a file the glob matches selects the target that writes it.
            assert_eq!(selected(&loaded, path), ["t", "u"], "{glob}");
        }
    }
}

#[test]
fn a_rewrites_value_outside_the_project_or_with_an_exception_is_refused() {
    for bad in [
        "/abs/data.txt",
        "~/data.txt",
        "C:/data.txt",
        "b\\data.txt",
        "../data.txt",
        "b/../data.txt",
        "./b/data.txt",
        "b//data.txt",
        "b/",
        "",
        "b/da\u{7}ta.txt",
        "!b/data.txt",
        "b/a**",
    ] {
        for (own, extra) in [
            (String::new(), rewrites(bad)),
            (rewrites(bad), String::new()),
        ] {
            let faults = load_project(&project(&own, &extra)).expect_err(bad);
            let says = |fault: &fastgate_diag::Diagnostic| {
                fault.code.id == "FG2013"
                    && fault
                        .cause
                        .contains("a `rewrites` entry is a file or a glob")
            };
            assert!(faults.iter().any(says), "{bad:?}: {faults:#?}");
        }
    }
}

#[cfg(feature = "schema")]
#[test]
fn explain_and_the_schema_describe_rewrites() {
    use fastgate_workspace::config::explain::explain;
    for key in ["target.<name>.rewrites", "boundary.<name>.rewrites"] {
        let explained = explain(key).expect(key);
        assert!(
            explained.description.contains("only writer"),
            "{key}: {}",
            explained.description
        );
        assert_eq!(explained.kind, "array of strings", "{key}");
    }
}
