//! `resources.container-memory` in the home file: how much memory each service may use here.

use super::Project;

const DB: &str = "\
services:
  one:
    run: [sh, tools/start.sh]
    cleanup: ['true']
";
const API: &str = "\
paths: [api/**]
custom:
  t: { type: test, run: [sh, -c, echo test >> NOTES/log], reads: [], resources: [db.one] }
";

/// A service that is still on has the size that it was started with. The size says nothing about a
/// test, so its pass holds.
#[test]
fn a_new_size_starts_a_new_service_and_ends_no_pass() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/resources/db.yaml", DB),
        (".fastgate/boundaries/api.yaml", API),
        (
            "tools/start.sh",
            "echo start $FASTGATE_MEMORY >> NOTES/log\n",
        ),
        ("api/code", "1"),
    ]);
    let home = project.sample.home.path().join("fastgate");
    let size = |mib: u32| {
        let text = format!(
            "reserve: {{ disk-floor: 0KiB }}\nresources: {{ container-memory: {mib}MiB }}\n"
        );
        std::fs::write(home.join("fastgate.yaml"), text).expect("written");
    };
    let run = || {
        let (report, exit) = project.ask(&["run"]);
        assert_eq!(exit, 0, "{report:#}");
        if !report["admission"].is_null() {
            let a = &report["admission"];
            let services = a["service_memory_bytes"].as_u64().expect("service bytes");
            assert!(services > 0);
            assert_eq!(
                a["runner_memory_bytes"].as_u64().unwrap() + services,
                a["memory_bytes"]
            );
        }
        project.noted()
    };
    size(96);
    assert_eq!(run(), ["start 100663296", "test"]);
    project.write("api/code", "2");
    assert_eq!(run(), ["test"], "the service is still on");
    size(128);
    assert_eq!(run(), [""; 0], "the pass still holds");
    project.write("api/code", "3");
    assert_eq!(run(), ["start 134217728", "test"]);
}
