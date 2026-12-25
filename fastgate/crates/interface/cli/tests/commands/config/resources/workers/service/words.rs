//! What the output hides of the values that a service gives its tests.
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

fn run_gc(p: &Project, env: &[(&str, &str)]) {
    let (doc, out) = p.json(super::super::warm::GC, env);
    assert!(out.status.success(), "{doc:#}");
}
