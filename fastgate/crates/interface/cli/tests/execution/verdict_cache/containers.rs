//! A target that starts containers keeps its pass once it names their images, until an image has
//! another ID. The engine is a script that knows the images of a file, so no container starts.

mod engines;

use super::*;
use std::time::{Duration, Instant};

/// Answers for the images in `ids`, and notes each call. While the file `down` is there, it knows
/// nothing of any image.
const ENGINE: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo "$*" >> "$here/calls"
[ "$1" != image ] || [ ! -f "$here/down" ] || exit 1
[ "$1 $2" = "image inspect" ] || exit 0
[ ! -f "$here/hang" ] || exec sleep 60
shift 4
for name in "$@"; do
    grep "^$name " "$here/ids" | cut -d' ' -f2 | grep . || exit 1
done
"#;

struct Engine {
    f: Fixture,
    bin: tempfile::TempDir,
}

impl Engine {
    /// The fixture's check, which starts a stack around its tests, with `line` as one more of it.
    fn new(line: &str) -> Self {
        let mut f = Fixture::new();
        let bin = tempfile::tempdir().unwrap();
        write_script(&bin.path().join("docker"), ENGINE);
        f.search = format!("{}:{FIXTURE_PATH}", bin.path().display()).into();
        f.write("compose.yaml", "services: {db: {image: 'db:1'}}\n");
        write_script(
            &f.root().join("suite.sh"),
            "#!/bin/sh\nset -e\ndocker compose up -d\n./reporter\ndocker compose down -v\n",
        );
        let config = CONFIG.replace("[./reporter]", "[./suite.sh]");
        f.configure(&format!("{config}{line}"));
        let engine = Self { f, bin };
        engine.holds("db:1 sha256:one\napi sha256:api\n");
        engine
    }

    fn holds(&self, images: &str) {
        fs::write(self.bin.path().join("ids"), images).unwrap();
    }

    /// Runs the target afresh, and gives why it stored or reused nothing.
    fn runs(&self) -> String {
        self.told().0
    }

    /// The same, and what the run warns of.
    fn told(&self) -> (String, String) {
        let before = self.f.count();
        let report = self.f.run("one");
        assert_eq!(self.f.count(), before + 1, "{report}");
        let why = report["targets"][0]["cache"].to_string();
        (why, report["diagnostics"].to_string())
    }
}

#[test]
fn a_target_that_names_its_images_keeps_its_pass_until_one_changes() {
    let engine = Engine::new("    container-images: ['db:1', api]\n");
    engine.f.prime();
    fs::write(engine.bin.path().join("calls"), "").unwrap();
    engine.f.assert_reused();
    let calls = fs::read_to_string(engine.bin.path().join("calls")).unwrap();
    assert!(
        !calls.is_empty() && calls.lines().all(|call| call.starts_with("image inspect ")),
        "a reused pass starts no container: {calls}"
    );

    engine.holds("db:1 sha256:two\napi sha256:api\n");
    engine.runs();
    engine.f.assert_reused();
    // The stack's own file is one of the checkout's files.
    engine.f.write("compose.yaml", "services: {}\n");
    engine.runs();
}

#[test]
fn a_target_that_starts_containers_and_names_none_runs_every_time() {
    let engine = Engine::new("");
    for _ in 0..2 {
        let why = engine.runs();
        assert!(why.contains("`docker` in `suite.sh` has a state"), "{why}");
        assert!(why.contains("`container-images` can name"), "{why}");
        let fake = "only calls a fake `docker`, write `container-images: []`";
        assert!(why.contains(fake), "{why}");
    }
}

#[test]
fn improve_says_what_to_write_after_five_refused_runs_and_ends_once_it_stands() {
    let engine = Engine::new("");
    let advice = || {
        let out = engine.f.invoke(&["improve", "--json"], "one");
        let doc = crate::common::assert_json_exit(&out, 0);
        let mut changes = doc["changes"].as_array().unwrap().iter();
        changes.find(|row| row["code"] == "FG6927").cloned()
    };
    for _ in 0..4 {
        engine.runs();
    }
    assert_eq!(advice(), None, "four runs are few");
    engine.runs();
    let row = advice().expect("five runs with one reason");
    let message = row["message"].as_str().unwrap();
    assert!(message.contains("`docker` in `suite.sh`"), "{message}");
    assert!(message.contains("`container-images: ["), "{message}");
    let next = row["next"].as_array().unwrap();
    let next: Vec<&str> = next.iter().map(|word| word.as_str().unwrap()).collect();
    assert_eq!(next[..3], ["fastgate", "analyze", "run"]);
    assert_eq!(engine.f.invoke(&next[1..], "one").status.code(), Some(0));

    engine.f.configure(&format!(
        "{}    container-images: ['db:1', api]\n",
        CONFIG.replace("[./reporter]", "[./suite.sh]")
    ));
    engine.runs();
    assert_eq!(advice(), None, "the newest run looked for a pass");
}

#[test]
fn an_engine_that_is_slow_or_lacks_an_image_makes_the_target_run_and_says_why() {
    let engine = Engine::new("    container-images: ['db:1']\n");
    engine.f.prime();
    engine.holds("other sha256:one\n");
    let (why, warned) = engine.told();
    let lacks = "because the image `db:1` is not on this computer. Pull or build it";
    assert!(why.contains(lacks), "{why}");
    assert!(warned.contains(lacks), "{warned}");

    engine.holds("db:1 sha256:one\n");
    let down = engine.bin.path().join("down");
    fs::write(&down, "").unwrap();
    let (why, warned) = engine.told();
    let silent = "because `docker` did not answer: `docker image inspect";
    assert!(why.contains(silent), "{why}");
    assert!(warned.contains(silent), "{warned}");
    fs::remove_file(down).unwrap();

    let hang = engine.bin.path().join("hang");
    fs::write(&hang, "").unwrap();
    let started = Instant::now();
    let why = engine.runs();
    assert!(
        why.contains("because `docker` did not answer in time: "),
        "{why}"
    );
    assert!(started.elapsed() < Duration::from_secs(30), "{why}");
    fs::remove_file(hang).unwrap();
    engine.f.assert_reused();
}

#[test]
fn why_names_the_image_that_changed_between_runs() {
    let engine = Engine::new("    container-images: ['db:1', api]\n");
    engine.runs();
    engine.holds("db:1 sha256:two\napi sha256:api\n");
    engine.runs();
    let out = engine.f.invoke(&["why", CHECK, "--json"], "one");
    let doc = crate::common::assert_json_exit(&out, 0);
    let why = doc["explanation"]["cache"]["why"].as_str().unwrap();
    assert!(why.contains("(changed: the image `db:1`)"), "{why}");
}

#[test]
fn an_image_that_changes_during_the_run_stores_no_pass() {
    let engine = Engine::new("    container-images: ['db:1']\n");
    let report = engine.f.run_held(|_| engine.holds("db:1 sha256:two\n"));
    let why = report["targets"][0]["cache"].to_string();
    assert!(
        why.contains("the image `db:1` changed during the command"),
        "{why}"
    );
    engine.runs();
    engine.f.assert_reused();
}

/// Tests that start containers from their own code name no engine, so Docker is asked.
#[test]
fn a_command_that_names_no_engine_still_rests_on_the_images_it_names() {
    let engine = Engine::new("    container-images: ['db:1']\n");
    write_script(&engine.f.root().join("suite.sh"), "#!/bin/sh\n./reporter\n");
    engine.f.prime();
    engine.holds("db:1 sha256:two\n");
    engine.runs();
}

fn with_shell_hosts(engine: &Engine) -> Output {
    let mut command = engine.f.command("one");
    command.args(["run", "--cache", "--json", CHECK]);
    for key in [
        "DOCKER_HOST",
        "DOCKER_CONTEXT",
        "CONTAINER_HOST",
        "CONTAINERD_ADDRESS",
        "CONTAINER_CONNECTION",
    ] {
        command.env(key, "inherited");
    }
    command.output().unwrap()
}

const EMPTY: &str = "    container-images: []\n";

#[test]
fn an_empty_image_list_disables_connections_but_allows_local_client_commands() {
    let engine = Engine::new(EMPTY);
    let client = engine.bin.path().join("docker");
    write_script(
        &client,
        r#"#!/bin/sh
set -eu
test "$DOCKER_HOST" = unix:///fastgate-container-images-is-empty
test "$CONTAINER_HOST" = "$DOCKER_HOST"
test "$CONTAINERD_ADDRESS" = "$DOCKER_HOST"
test -z "${DOCKER_CONTEXT:-}${CONTAINER_CONNECTION:-}"
test "$*" = 'compose config'
"#,
    );
    let config = CONFIG.replace("[./reporter]", "[./suite.sh]");
    engine.f.settings(
        "checks: { variables: { keep: [DOCKER_HOST, DOCKER_CONTEXT, CONTAINER_HOST, CONTAINERD_ADDRESS, CONTAINER_CONNECTION] } }\n",
        &format!("{config}{EMPTY}"),
    );
    let suite = engine.f.root().join("suite.sh");
    let run = || with_shell_hosts(&engine);
    write_script(
        &suite,
        "#!/bin/sh\nset -e\necho docker.sock\ndocker compose config\n./reporter\n",
    );
    passed(run());
    assert_reused(&passed(run()), &[CHECK]);
    write_script(&suite, "#!/bin/sh\nset -e\ndocker run db\n./reporter\n");
    assert_ne!(code(&run()), 0);
    assert_eq!(engine.f.count(), 1);
}

#[test]
fn an_empty_image_list_counts_installed_clients_even_when_a_fake_handles_the_call() {
    let engine = Engine::new(EMPTY);
    write_script(
        &engine.f.root().join("suite.sh"),
        "#!/bin/sh\nset -e\ndocker() { :; }\ndocker compose up\n./reporter\n",
    );
    engine.f.prime();
    let client = engine.bin.path().join("podman");
    write_script(&client, "#!/bin/sh\nexit 1\n");
    engine.runs();
    engine.f.assert_reused();
    write_script(&client, "#!/bin/sh\nexit 2\n");
    engine.runs();
    engine.f.assert_reused();
    assert!(!engine.bin.path().join("calls").exists());
}

#[test]
fn an_empty_image_list_yields_to_configured_hosts_and_explains_why() {
    let engine = Engine::new(EMPTY);
    let config = CONFIG.replace("[./reporter]", "[./suite.sh]").replace(
        "VARIANT: fixture",
        "VARIANT: fixture, DOCKER_HOST: configured",
    );
    engine.f.configure(&format!("{config}{EMPTY}"));
    write_script(
        &engine.bin.path().join("docker"),
        "#!/bin/sh\ntest \"$DOCKER_HOST\" = configured\n",
    );
    for _ in 0..2 {
        let why = engine.runs();
        assert!(
            why.contains("DOCKER_HOST") && why.contains("container-images: []"),
            "{why}"
        );
    }
    let out = engine.f.invoke(&["why", CHECK, "--json"], "one");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let why = doc["explanation"]["cache"]["why"].as_str().unwrap();
    assert!(
        why.contains("DOCKER_HOST") && why.contains("overrides"),
        "{why}"
    );
}
