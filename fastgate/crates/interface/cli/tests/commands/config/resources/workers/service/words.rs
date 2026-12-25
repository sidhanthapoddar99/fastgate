//! What a service hears of the person's shell, and what the output hides of the values that it gives
//! its tests.
use super::crash::before;
use super::place::{PLACES, places};
use super::*;

/// The password of a local database is often an ordinary word, and hiding it would spoil the names
/// of tests. It stands in the project's own file. What only the running service knows stays hidden.
#[test]
fn a_password_that_the_services_own_file_shows_is_hidden_only_in_a_url() {
    places(|p, state, env| {
        let services = PLACES.replace("ROOT", state.to_str().unwrap());
        let url = "export: [PLACE, URL, MADE_TOKEN]\n  own:";
        let services = services.replacen("export: [PLACE]\n  own:", url, 1);
        let more = "'{EVENTS}/fixed', URL: 'fake://root:test@127.0.0.1/app' }";
        let services = services.replacen("'{EVENTS}/fixed' }", more, 1);
        common::write(p.dir.path(), ".fastgate/resources/places.yaml", &services);
        let script = fs::read_to_string(p.dir.path().join("place.sh")).unwrap();
        let start = "start)\n    echo MADE_TOKEN=made-by-start >> \"$FASTGATE_ENV\"";
        let script = script.replacen("start)", start, 1);
        let look = "look)\n    echo \"an attested test at $URL with $MADE_TOKEN\"";
        let script = script.replacen("look)", look, 1);
        common::write(p.dir.path(), "place.sh", &script);
        let (doc, out) = p.json(&["run", "api.fixed", "--no-cache", "--json"], env);
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
        let said = "an attested test at fake://root:[redacted]@127.0.0.1/app with [redacted]\n";
        assert!(log.contains(said), "{log}");
        run_gc(p, env);
    });
}

/// The password that a service makes for one copy ends with it. The log of the test, what a person
/// reads and what fastgate keeps say nothing of it, though the test prints it and fails.
#[test]
fn a_password_made_for_one_copy_is_hidden_and_forgotten() {
    fixture(|p, state, env| {
        let script = SCRIPT.replacen("fake://tests@", "fake://tests:hidden$id@", 1);
        common::write(p.dir.path(), "service.sh", &script);
        let tells = "word=${DATABASE_URL#*tests:}\necho \"its password is ${word%%@*}\"\nexit 1\n";
        before(p, "client.sh", "if test \"$#\" = 1; then", tells);
        let (doc, run) = p.json(&["run", "api.a", "--json"], env);
        assert!(!run.status.success(), "{doc:#}");
        let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
        assert!(log.contains("its password is [redacted]"), "{log}");
        let last = p.run(&["last", "--failed"], env);
        let shown = [run.stdout, run.stderr, last.stdout, last.stderr].concat();
        let shown = String::from_utf8_lossy(&shown);
        let made = said(state, "made");
        assert!(!made.is_empty());
        for word in made.iter().map(|copy| format!("hidden{copy}")) {
            assert!(!shown.contains(&word), "{shown}");
            for kept in [p.home.path(), Path::new(env[1].1)] {
                let files = common::files_with(kept, &word);
                assert_eq!(files, Vec::<std::path::PathBuf>::new());
            }
        }
        run_gc(p, env);
    });
}

/// The shell of a person can lead to a real database. No command of a service hears of that, and a
/// test gets the address of its copy in its place.
#[test]
fn no_command_of_a_service_sees_the_database_of_the_shell() {
    fixture(|p, state, env| {
        let looks = "if env | grep real.example; then\n    \
                     echo \"$1\" >> \"$EVENTS/leaks\"\n    exit 1\nfi\n";
        before(p, "service.sh", "case \"$1\" in", looks);
        let shell = [
            ("DATABASE_URL", "fake://root@real.example/app"),
            ("ADMIN_URL", "fake://root@real.example/app"),
            ("PGHOST", "real.example"),
            ("PGHOSTADDR", "real.example"),
            ("PGSERVICE", "real.example"),
        ];
        let env = &[env, &shell].concat();
        let (doc, out) = p.json(ALL, env);
        assert!(!state.join("leaks").exists(), "{doc:#}");
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        run_gc(p, env);
        assert!(!state.join("leaks").exists());
        for word in ["start", "ready", "copy", "drop", "remove"] {
            assert!(!said(state, word).is_empty(), "{word} ran");
        }
    });
}

fn run_gc(p: &Project, env: &[(&str, &str)]) {
    let (doc, out) = p.json(super::super::warm::GC, env);
    assert!(out.status.success(), "{doc:#}");
}
