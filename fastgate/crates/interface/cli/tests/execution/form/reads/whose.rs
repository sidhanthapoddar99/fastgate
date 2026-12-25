//! Whose pass a read counts for: that of the group or the command that says it, or that of every
//! check of the boundary when the boundary says it.

use super::Project;

#[test]
fn a_read_counts_for_the_check_that_says_it_and_one_of_the_boundary_for_all() {
    let command = |name: &str, reads: &str| {
        format!("  {name}: {{ type: test, run: [sh, api/note.sh, {name}], reads: [{reads}] }}\n")
    };
    let api = format!(
        "paths: [api/**]\nreads: [shared/text]\ncustom:\n{}{}",
        command("one", "docs/one.md"),
        command("two", ""),
    );
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/api.yaml", &api),
        ("api/note.sh", "echo \"$1\" >> NOTES/log\n"),
        ("shared/text", "1"),
        ("docs/one.md", "1"),
        ("docs/two.md", "1"),
    ]);
    let ran = |what: &str, fresh: &[&str]| {
        let (report, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "{what}: {report:#}");
        let mut names = project.noted();
        names.sort();
        assert_eq!(names, fresh, "{what}: {report:#}");
    };
    ran("a first run", &["one", "two"]);
    ran("nothing changed", &[]);
    for (file, fresh) in [
        ("docs/one.md", &["one"][..]),
        ("docs/two.md", &[]),
        ("shared/text", &["one", "two"]),
        ("api/more", &["one", "two"]),
    ] {
        project.write(file, "2");
        ran(file, fresh);
        ran("nothing changed since", &[]);
    }
}
