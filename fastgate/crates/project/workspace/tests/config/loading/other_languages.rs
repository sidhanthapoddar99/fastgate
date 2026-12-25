//! The cache of mypy, which changes only how fast its own check is.

use crate::config::form::Project;

#[test]
fn mypys_cache_is_off_by_default_and_changes_no_other_check() {
    let api = "language: python\npaths: ['**']\nlint: true\ntypecheck: true\n";
    let project = |python: &str| {
        Project::new(&[
            ("pyproject.toml", "[project]\nname = \"api\"\n"),
            ("api/__init__.py", ""),
            (".fastgate/boundaries/api.yaml", api),
            (".fastgate/languages/python.yaml", python),
        ])
    };
    let [plain, off, on] = ["", "mypy-incremental: false\n", "mypy-incremental: true\n"]
        .map(|text| project(text).loaded());
    for (name, mypy) in [("api.lint", false), ("api.typecheck", true)] {
        let [plain, off, on] = [&plain, &off, &on].map(|loaded| &loaded.config.checks[name].unit);
        assert!(plain.same_invocation(off) && !plain.incremental, "{name}");
        assert_eq!(on.incremental, mypy, "{name}");
        assert_eq!(plain.same_invocation(on), !mypy, "{name}");
    }

    // `project` could put the cache in the checkout.
    let faults = project("mypy-incremental: project\n").faults();
    let key = "`languages.python.mypy-incremental`";
    assert!(faults.len() == 1 && faults[0].contains(key), "{faults:?}");
}
