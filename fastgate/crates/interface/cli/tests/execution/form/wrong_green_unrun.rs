//! A test that no group takes never runs, so its red is never seen.

use super::Project;

#[test]
fn a_test_file_that_no_group_takes_is_named() {
    for (language, taken, left) in [
        ("python", "api/unit/test_a.py", "api/other/test_b.py"),
        ("javascript", "api/unit/a.test.js", "api/other/b.test.js"),
    ] {
        let boundary = format!(
            "paths: [api/**]\nlanguage: {language}\nlint: false\nformat: false\n\
             typecheck: false\ntest:\n  unit: {{ files: ['api/unit/**'] }}\n"
        );
        let project = Project::new(&[
            (".fastgate/fastgate.yaml", ""),
            (".fastgate/boundaries/api.yaml", &boundary),
            ("pyproject.toml", "[tool.pytest.ini_options]\n"),
            (
                "package.json",
                "{ \"devDependencies\": { \"vitest\": \"*\" } }\n",
            ),
            (taken, ""),
            (left, ""),
        ]);
        let (doc, _) = project.ask(&["check"]);
        assert!(doc.to_string().contains(left), "{language}: {doc:#}");
    }
}
