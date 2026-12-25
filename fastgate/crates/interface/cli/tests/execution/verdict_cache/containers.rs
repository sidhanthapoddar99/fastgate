//! A target that starts containers keeps its pass once it names their images, until an image has
//! another ID. The engine is a script that knows the images of a file, so no container starts.

mod engines;

use super::*;
use std::time::{Duration, Instant};

/// Answers for the images in `ids`, and notes each call.
const ENGINE: &str = r#"#!/bin/sh
here=$(dirname "$0")
echo "$*" >> "$here/calls"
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
    /// The fixture's target, which starts a stack around its tests, with `key` in its table.
    fn new(key: &str) -> Self {
        let mut f = Fixture::new();
        let bin = tempfile::tempdir().unwrap();
        write_script(&bin.path().join("docker"), ENGINE);
        f.search = format!("{}:{FIXTURE_PATH}", bin.path().display()).into();
        f.write("compose.yaml", "services: {db: {image: 'db:1'}}\n");
        write_script(
            &f.root().join("suite.sh"),
            "#!/bin/sh\nset -e\ndocker compose up -d\n./reporter\ndocker compose down -v\n",
        );
        let config = CONFIG
            .replace("\"./reporter\"", "\"./suite.sh\"")
            .replace("cache-inputs = \"declared\"\n", key);
        f.configure(&config);
        let engine = Self { f, bin };
        engine.holds("db:1 sha256:one\napi sha256:api\n");
        engine
    }

    fn holds(&self, images: &str) {
        fs::write(self.bin.path().join("ids"), images).unwrap();
    }

    /// Runs the target afresh, and gives why it stored or reused nothing.
    fn runs(&self) -> String {
        let before = self.f.count();
        let report = self.f.run("one");
        assert_eq!(self.f.count(), before + 1, "{report}");
        report["targets"][0]["cache"].to_string()
    }
}

#[test]
fn a_target_that_names_its_images_keeps_its_pass_until_one_changes() {
    let engine = Engine::new("container-images = ['db:1', 'api']\n");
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
    }
}

#[test]
fn an_engine_that_is_slow_or_lacks_an_image_makes_the_target_run_and_says_why() {
    let engine = Engine::new("container-images = ['db:1']\n");
    engine.f.prime();
    engine.holds("other sha256:one\n");
    let why = engine.runs();
    assert!(
        why.contains("`container-images` are not all known"),
        "{why}"
    );
    assert!(why.contains("docker image inspect"), "{why}");

    engine.holds("db:1 sha256:one\n");
    let hang = engine.bin.path().join("hang");
    fs::write(&hang, "").unwrap();
    let started = Instant::now();
    let why = engine.runs();
    assert!(why.contains("did not finish in time"), "{why}");
    assert!(started.elapsed() < Duration::from_secs(30), "{why}");
    fs::remove_file(hang).unwrap();
    engine.f.assert_reused();
}

#[test]
fn an_image_that_changes_during_the_run_stores_no_pass() {
    let engine = Engine::new("container-images = ['db:1']\n");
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
    let engine = Engine::new("container-images = ['db:1']\n");
    write_script(&engine.f.root().join("suite.sh"), "#!/bin/sh\n./reporter\n");
    engine.f.prime();
    engine.holds("db:1 sha256:two\n");
    engine.runs();
}
