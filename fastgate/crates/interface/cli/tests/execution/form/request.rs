//! `request`: no two programs that fastgate starts for a check get the same value.

use super::{Project, lock, package};
use std::collections::BTreeSet;
use std::path::Path;

/// Two tests that end only once both have noted their values, so they run at once.
const LIB: &str = r##"#[cfg(test)]
mod tests {
    use std::{env::var, fs, io::Write, net::TcpListener, thread::sleep, time::{Duration, Instant}};
    fn note(name: &str) {
        let [port, schema, work, url] = ["PORT", "SCHEMA", "WORK", "URL"].map(|name| var(name).unwrap());
        assert_eq!(url, format!("http://localhost:{port}/{schema}"));
        let _server = TcpListener::bind(format!("127.0.0.1:{port}")).unwrap();
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        fs::write(format!("{work}/{name}"), "").unwrap();
        let log = fs::OpenOptions::new().create(true).append(true).open("NOTES/log");
        log.unwrap().write_all(format!("{port} {schema} {work}\n").as_bytes()).unwrap();
        let late = Instant::now() + Duration::from_secs(60);
        while fs::read_to_string("NOTES/log").unwrap().lines().count() < 2 {
            assert!(Instant::now() < late, "the other test does not run");
            sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn one() { note("one") }
    #[test]
    fn two() { note("two") }
}
"##;
const SERVE: &str = "test \"$1\" = \"--port=$PORT\" || exit 1\n\
                     test \"$URL\" = \"http://localhost:$PORT\" || exit 1\n\
                     : > \"$WORK/own\"\necho \"$PORT $SCHEMA $WORK\" >> NOTES/log\n";

#[test]
fn each_test_and_each_command_gets_values_of_its_own() {
    let project = Project::new(&[
        ("app/Cargo.toml", &package("app")),
        ("app/Cargo.lock", &lock("app")),
        ("app/src/lib.rs", LIB),
        ("serve", SERVE),
        (
            ".fastgate/fastgate.yaml",
            "checks: { env: { PORT: \"1\" } }\n",
        ),
        (
            ".fastgate/boundaries/app.yaml",
            "language: rust\npaths: [app/**]\nlint: false\nformat: false\ntypecheck: false\n\
             case-limit: 2m\ntest:\n  unit:\n    \
             request: { PORT: port, SCHEMA: name, WORK: folder }\n    \
             env: { URL: \"http://localhost:{PORT}/{SCHEMA}\" }\n",
        ),
        (
            ".fastgate/boundaries/tools.yaml",
            "paths: [serve]\ncustom:\n  serve:\n    type: test\n    \
             run: [sh, serve, \"--port={PORT}\"]\n    reads: [serve]\n    after: [app.unit]\n    \
             request: { PORT: port, SCHEMA: name, WORK: folder }\n    \
             env: { URL: \"http://localhost:{PORT}\" }\n",
        ),
    ]);
    let ask = || project.ask(&["run", "app.unit", "tools.serve"]);
    let (report, exit) = ask();
    assert_eq!(exit, 0, "{report:#}");
    let noted = project.noted();
    assert_eq!(noted.len(), 3, "{noted:?}");
    let values: BTreeSet<&str> = noted.iter().flat_map(|line| line.split(' ')).collect();
    assert_eq!(values.len(), 9, "two programs share a value: {noted:?}");
    let folders = values.iter().filter(|value| value.contains('/'));
    assert!(folders.clone().count() == 3 && !folders.into_iter().any(|at| Path::new(at).exists()));
    // The next run would get others, and that says nothing about the tests.
    let (report, exit) = ask();
    assert_eq!((project.noted(), exit), (Vec::new(), 0), "{report:#}");
}
