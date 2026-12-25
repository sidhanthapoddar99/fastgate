//! A short check name works on the command line when only one check has that name.

use super::Project;

#[test]
fn a_short_name_runs_when_unique_and_refuses_when_ambiguous() {
    let api = "paths: [api/**]\ncustom:\n  \
               only_here: { type: test, run: [sh, api/note, only_here], reads: [] }\n  \
               shared: { type: test, run: [sh, api/note, api.shared], reads: [] }\n";
    let web = "paths: [web/**]\ncustom:\n  \
               shared: { type: test, run: [sh, web/note, web.shared], reads: [] }\n";
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/api.yaml", api),
        (".fastgate/boundaries/web.yaml", web),
        ("api/note", "echo $1 >> NOTES/log\n"),
        ("web/note", "echo $1 >> NOTES/log\n"),
    ]);

    let (report, exit) = project.ask(&["run", "only_here"]);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(project.noted(), ["only_here"]);

    let (report, exit) = project.ask(&["why", "only_here"]);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(report["target"], "api.only_here", "{report:#}");

    let (report, exit) = project.ask(&["times", "only_here"]);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(report["target"], "api.only_here", "{report:#}");

    let (report, exit) = project.ask(&["run", "shared"]);
    assert_eq!(exit, 2, "{report:#}");
    let text = report.to_string();
    for want in ["FG6029", "api.shared", "web.shared"] {
        assert!(text.contains(want), "{want}: {report:#}");
    }

    let (report, exit) = project.ask(&["run", "api", "--no-cache"]);
    assert_eq!(exit, 0, "{report:#}");
    let mut ran = project.noted();
    ran.sort();
    assert_eq!(ran, ["api.shared", "only_here"]);
}
