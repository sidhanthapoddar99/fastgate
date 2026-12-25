//! Which value of a variable a test gets when several places give it one.

use super::Project;

/// Every name of a place with a value of its own. Values that lead to a database have a way of their
/// own to the test.
const MAIN: &str = "checks:\n  variables: { mode: MODE, keep: [A_URL, B_URL] }\n  \
                    env: { B_URL: project, C_URL: 'DBproject', D_URL: 'DBproject' }\n";
const SERVICE: &str = "services:\n  s:\n    run: [sh, begin]\n    cleanup: ['true']\n    reads: []\n    \
                       refresh: { run: [sh, fresh], cleanup: ['true'] }\n    \
                       env: { A_URL: 'DBservice', C_URL: 'DBservice', D_URL: 'DBservice', \
                       E_URL: 'DBservice', HIDDEN: 'DBservice' }\n    \
                       export: [A_URL, C_URL, D_URL, E_URL]\n";
const BOUNDARY: &str = "paths: [api/**]\nenv: { D_URL: 'DBboundary', F_URL: '{E_URL}/b' }\n\
                        custom:\n  t:\n    type: test\n    run: [sh, note, '{file}']\n    \
                        each: [api/*]\n    reads: []\n    resources: [db.s: { refresh: FRESH }]\n    \
                        env: { E_URL: 'DBcheck', G_URL: '{C_URL}/g' }\n";
const NOTE: &str = "echo \"$A_URL $B_URL $C_URL $D_URL $E_URL $F_URL $G_URL ${HIDDEN-none}\" \
                    >> NOTES/log\n";

/// From weak to strong: the shell, the project, the boundary, the services, the check itself.
#[test]
fn a_service_beats_what_stands_above_the_check_and_the_check_beats_the_service() {
    for mode in ["inherit", "strict"] {
        for fresh in ["true", "each-test"] {
            for db in ["", "postgres://h/"] {
                let text = |text: &str| {
                    let text = text.replace("MODE", mode).replace("FRESH", fresh);
                    text.replace("'DB", &format!("'{db}"))
                };
                let mut project = Project::new(&[
                    (".fastgate/fastgate.yaml", &text(MAIN)),
                    (".fastgate/resources/db.yaml", &text(SERVICE)),
                    (".fastgate/boundaries/api.yaml", &text(BOUNDARY)),
                    ("api/code", "1"),
                    ("begin", "echo begin >> NOTES/log\n"),
                    ("fresh", "echo COPY=1 >> \"$FASTGATE_ENV\"\n"),
                    ("note", NOTE),
                ]);
                project.env.extend([("A_URL", "shell"), ("B_URL", "shell")]);
                let (report, exit) = project.ask(&["check"]);
                assert_eq!(exit, 0, "{report:#}");
                let (report, exit) = project.ask(&["run", "api.t"]);
                assert_eq!(exit, 0, "{report:#}");
                let noted = project.noted().join(" ");
                let got = "begin service project service service check check/b service/g none";
                // The values alone, and no value of the wrong place.
                assert_eq!(noted.replace(db, ""), got, "{mode}, {fresh}, {noted}");
            }
        }
    }
}

#[test]
fn boundary_variables_keep_holds_only_for_that_boundary() {
    use crate::common::target;
    for mode in ["inherit", "strict"] {
        let var = if mode == "inherit" {
            "SSH_AUTH_SOCK"
        } else {
            "MY_DEPLOY_TOKEN"
        };
        let main = format!("checks:\n  variables: {{ mode: {mode} }}\n");
        let deploy = format!(
            "paths: [deploy/**]\nvariables: {{ keep: [{var}] }}\ncustom:\n  t:\n    type: test\n    run: [sh, -c, 'echo \"deploy=${var}\" >> NOTES/log']\n    reads: []\n"
        );
        let other = format!(
            "paths: [other/**]\ncustom:\n  t:\n    type: test\n    run: [sh, -c, 'echo \"other=${var}\" >> NOTES/log']\n    reads: []\n"
        );
        let mut project = Project::new(&[
            (".fastgate/fastgate.yaml", &main),
            (".fastgate/boundaries/deploy.yaml", &deploy),
            (".fastgate/boundaries/other.yaml", &other),
            ("deploy/a.txt", "1\n"),
            ("other/a.txt", "1\n"),
        ]);
        project.env = vec![(var, "v1")];
        let (doc, exit) = project.ask(&["run", "--all"]);
        assert_eq!(exit, 0, "{mode}: {doc:#}");
        let mut noted = project.noted();
        noted.sort();
        assert_eq!(noted, ["deploy=v1", "other="], "{mode}");

        project.env = vec![(var, "v2")];
        let (doc, exit) = project.ask(&["run", "--all"]);
        assert_eq!(exit, 0, "{mode}: {doc:#}");
        assert_eq!(
            target(&doc, "deploy.t")["cache"]["state"],
            "fresh",
            "{mode}: {doc:#}"
        );
        assert_eq!(
            target(&doc, "other.t")["cache"]["state"],
            "reused",
            "{mode}: {doc:#}"
        );
        assert_eq!(project.noted(), ["deploy=v2"], "{mode}");
    }
}

#[test]
fn boundary_variables_remove_holds_only_for_that_boundary() {
    use crate::common::target;
    let mut project = Project::new(&[
        (".fastgate/fastgate.yaml", "{}\n"),
        (
            ".fastgate/boundaries/clean.yaml",
            "paths: [clean/**]\nvariables: { remove: [MY_NOISE] }\ncustom:\n  t:\n    type: test\n    run: [sh, -c, 'echo \"clean=$MY_NOISE\" >> NOTES/log']\n    reads: []\n",
        ),
        (
            ".fastgate/boundaries/noisy.yaml",
            "paths: [noisy/**]\ncustom:\n  t:\n    type: test\n    run: [sh, -c, 'echo \"noisy=$MY_NOISE\" >> NOTES/log']\n    reads: []\n",
        ),
        ("clean/a.txt", "1\n"),
        ("noisy/a.txt", "1\n"),
    ]);
    project.env = vec![("MY_NOISE", "v1")];
    let (doc, exit) = project.ask(&["run", "--all"]);
    assert_eq!(exit, 0, "{doc:#}");
    let mut noted = project.noted();
    noted.sort();
    assert_eq!(noted, ["clean=", "noisy=v1"]);

    project.env = vec![("MY_NOISE", "v2")];
    let (doc, exit) = project.ask(&["run", "--all"]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(
        target(&doc, "clean.t")["cache"]["state"],
        "reused",
        "{doc:#}"
    );
    assert_eq!(
        target(&doc, "noisy.t")["cache"]["state"],
        "fresh",
        "{doc:#}"
    );
    assert_eq!(project.noted(), ["noisy=v2"]);
}
