//! The restart of a command with the variables that its checks get: it comes before anything is made
//! of the files.

use super::{MAIN, Project, texts};
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_workspace::config::load::{Enter, after_environment};

/// What a load says whose command would restart as early as it can: the variables that it hands on,
/// or the faults of the config when it got as far as them.
fn said(files: &[(&str, &str)]) -> Vec<String> {
    let restart = Enter {
        early: |_, named| {
            let said = format!("keeps {:?}, removes {:?}", named.keep, named.remove);
            Err(vec![Diagnostic::error(&CANNOT_START, said)])
        },
        ..Enter::NOTHING
    };
    let project = Project::new(files);
    let loaded = after_environment(&project.options(), restart).map(|_| ());
    texts(&loaded.expect_err("a restart or a fault"))
}

fn boundary(more: &str) -> String {
    format!(
        "paths: [api/**]\ncustom:\n  look: {{ type: check, run: [look], recipes: [gone] }}\n{more}"
    )
}

const API: &str = ".fastgate/boundaries/api.yaml";

#[test]
fn a_restart_comes_before_the_faults_of_the_whole_and_has_every_name() {
    let api = boundary("variables: { keep: [OF_API] }\n");
    let main = "min-version: 0.9.0\nchecks: { variables: { keep: [OURS], remove: [NOISE] } }\n";
    let said = said(&[(API, &api), (MAIN, main)]);
    assert_eq!(said.len(), 1, "{said:?}");
    let names = r#"keeps ["OURS", "OF_API"], removes ["NOISE"]"#;
    assert!(said[0].contains(names), "{said:?}");
}

/// Without `HOME` in its environment, the next process would look for another home.
#[test]
fn a_name_that_no_config_may_have_restarts_nothing() {
    let main = "min-version: 0.9.0\nchecks: { variables: { remove: [HOME] } }\n";
    let said = said(&[(API, &boundary("")), (MAIN, main)]);
    assert!(
        said.iter()
            .any(|fault| fault.contains("this name is reserved")),
        "{said:?}"
    );
    assert!(
        !said.iter().any(|fault| fault.contains("removes")),
        "{said:?}"
    );
}
