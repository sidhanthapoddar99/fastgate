//! A change narrows a group of Rust tests to the packages that it reaches, but not when a service of
//! the group is made from what changed: any test may use the service.

use super::Project;

const LOCK: &str = "version = 4\n\n[[package]]\nname = \"seed\"\nversion = \"0.1.0\"\n\n\
                    [[package]]\nname = \"shop\"\nversion = \"0.1.0\"\n";
const SERVICE: &str = "services:\n  store:\n    run: [sh, tools/start.sh]\n    \
                       cleanup: [sh, tools/stop.sh]\n    reads: [seed/**]\n";

fn member(name: &str) -> String {
    format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n")
}

#[test]
fn a_package_that_a_service_is_made_from_runs_every_package() {
    for (resources, whole) in [("", false), ("resources: [data.store]\n", true)] {
        let group = format!(
            "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n{resources}"
        );
        let project = Project::new(&[
            (".fastgate/fastgate.yaml", ""),
            (".fastgate/resources/data.yaml", SERVICE),
            (".fastgate/boundaries/app.yaml", &group),
            ("tools/start.sh", ""),
            ("tools/stop.sh", ""),
            (
                "Cargo.toml",
                "[workspace]\nresolver = '3'\nmembers = ['seed', 'shop']\n",
            ),
            ("Cargo.lock", LOCK),
            ("seed/Cargo.toml", &member("seed")),
            ("seed/src/lib.rs", "#[test]\nfn one() {}\n"),
            ("shop/Cargo.toml", &member("shop")),
            ("shop/src/lib.rs", "#[test]\nfn two() {}\n"),
        ]);
        project.write("seed/src/lib.rs", "#[test]\nfn other() {}\n");
        let (why, _) = project.ask(&["why", "app.unit", "--changed", "HEAD"]);
        let because = why["explanation"]["selection"]["because"].to_string();
        let every = "seed/src/lib.rs: every package runs: a service that any of its tests may use";
        assert_eq!(because.contains(every), whole, "{resources:?}: {why:#}");
    }
}
