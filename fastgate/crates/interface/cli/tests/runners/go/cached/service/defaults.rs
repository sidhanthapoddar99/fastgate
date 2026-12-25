//! Only the private Go settings file enables the integration test.
use super::{Sample, Value, fixture, fs, old_project, project};
use crate::common;
use std::ffi::OsStr;
use std::path::Path;

const PLAIN: &str = "package fixture\nimport \"testing\"\nfunc TestPlain(t *testing.T) {}\n";

struct Service {
    dir: tempfile::TempDir,
    sample: Sample,
    path: String,
}

impl Service {
    /// A project whose one boundary, `app`, has this `custom`.
    fn new(custom: &str) -> Self {
        Self::of(|_| {
            let sample = project(PLAIN);
            let app = format!("paths: ['**']\ncustom:\n{custom}");
            sample.config(&[("boundaries/app.yaml", &app)]);
            sample
        })
    }

    /// A project with this `fastgate.toml`, for the steps that only that form has.
    fn old(config: impl FnOnce(&Path) -> String) -> Self {
        Self::of(|dir| old_project(PLAIN, &config(dir)))
    }

    /// `project` gets the folder of the tools.
    fn of(project: impl FnOnce(&Path) -> Sample) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture::shim(
            dir.path(),
            "go",
            &format!("echo \"$* $GOFLAGS\" >> '{}/calls'", dir.path().display()),
        );
        fixture::container_step(dir.path());
        let sample = project(dir.path());
        let root = sample.dir.path();
        fs::write(
            root.join("integration_test.go"),
            format!(
                r#"//go:build integration

package fixture
import ("os"; "testing")
func TestSmoke(t *testing.T) {{
    data, err := os.ReadFile("{}")
    if err != nil || string(data) != "good" {{ t.Fatal("bad service", err) }}
}}
"#,
                dir.path().join("response").display()
            ),
        )
        .unwrap();
        fs::write(root.join("smoke.sh"), "exec go test ./...\n").unwrap();
        fs::write(
            root.join("setup.sh"),
            "set -e\ndocker run fixture:1\nexec sh smoke.sh\n",
        )
        .unwrap();
        common::commit(root, "check service");
        let path = format!("{}:{path}", dir.path().display());
        Self { dir, sample, path }
    }

    fn check(&self, targets: &[&str]) -> (Value, i32) {
        self.check_with(targets, &[])
    }

    /// [`Service::check`] with the run's own variables `env` added.
    fn check_with(&self, targets: &[&str], env: &[(&str, &OsStr)]) -> (Value, i32) {
        let cache = crate::common::go_seed::cache_of(
            self.sample.home.path(),
            &crate::common::go_seed::Library::ALL,
        );
        let out = self
            .sample
            .kept_command()
            .args(["run", "--json", "--no-fail-fast"])
            .args(targets)
            .env_remove("GOFLAGS")
            .env_remove("GOCACHE")
            .env_remove("GOCACHEPROG")
            .env("GOCACHE", cache)
            .env("GOTOOLCHAIN", "local")
            .env("PATH", &self.path)
            .env("GOENV", self.dir.path().join("settings"))
            .envs(env.iter().copied())
            .output()
            .unwrap();
        common::document(&out)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.dir.path().join(name), text).unwrap();
    }

    fn probes(&self) -> usize {
        fs::read_to_string(self.dir.path().join("calls"))
            .unwrap()
            .lines()
            .filter(|line| line.starts_with("env GOFLAGS "))
            .count()
    }
}

fn guarded(flags: &str) -> Service {
    Service::old(|_| {
        format!(
            r#"
[step.service]
command = ["docker", "run", "fixture:1"]
env = {{ GOENV = "off" }}

[target.check]
runner = "command"
needs = ["service"]
command = ["sh", "smoke.sh"]
container-images = ["fixture:1"]
{flags}
"#
        )
    })
}

mod steps;

#[test]
fn guard_defaults_key_the_go_settings_when_the_image_stays_the_same() {
    let guard = guarded("");
    guard.write("image", "bad");
    guard.write("settings", "GOFLAGS=-p=2\n");
    let (first, code) = guard.check(&["check"]);
    assert_eq!(code, 0, "{first}");
    let (hit, _) = guard.check(&["check"]);
    assert!(!hit["targets"][0]["reused"].is_null(), "{hit}");
    guard.write("settings", "GOFLAGS=-p=2 -tags=integration\n");
    let (last, code) = guard.check(&["check"]);
    assert_eq!(code, 1, "{last}");
    assert_eq!(guard.probes(), 3);
}

#[test]
fn guard_defaults_are_shared_across_independent_workers() {
    let tests = |name| format!("  {name}: {{ type: test, run: [go, test, ./...] }}\n");
    let guard = Service::new(&["one", "two"].map(tests).concat());
    guard.write("settings", "GOFLAGS=-p=2\n");
    let (doc, code) = guard.check(&["app.one", "app.two"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(guard.probes(), 1);
}

#[test]
fn guard_defaults_are_skipped_on_ordinary_commands() {
    let plain = "  plain: { type: test, run: [go, test, ./...], reads: [] }\n";
    let guard = Service::new(plain);
    guard.write("settings", "GOFLAGS=-p=2\n");
    let (doc, code) = guard.check(&["app.plain"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(guard.probes(), 0);
}

/// The script starts, because its text proves no launch. GOFLAGS stays as it was, so the Go it
/// starts reads its own settings, and no pass is kept whose key would lack them.
#[test]
fn guard_defaults_unavailable_keep_the_tags_warn_and_store_no_pass() {
    let guard = guarded("");
    let shim = guard.dir.path().join("bin/go");
    let body = fs::read_to_string(&shim).unwrap();
    let refusing = "if [ \"$*\" = 'env GOFLAGS' ]; then exit 2; fi\nexec \"$real\"";
    fs::write(shim, body.replace("exec \"$real\"", refusing)).unwrap();
    guard.write("settings", "GOFLAGS=-tags=integration\n");
    guard.write("image", "bad");
    let (doc, code) = guard.check(&["check"]);
    assert_eq!(code, 1, "the integration test ran: {doc}");
    guard.write("image", "good");
    for _ in 0..2 {
        let (doc, code) = guard.check(&["check"]);
        assert_eq!(code, 0, "{doc}");
        assert!(
            doc.to_string().contains("without changing GOFLAGS"),
            "{doc}"
        );
        assert!(doc["targets"][0]["reused"].is_null(), "{doc}");
    }
}

#[test]
fn guard_defaults_key_the_steps_own_settings_file() {
    let guard = Service::old(|dir| {
        format!(
            r#"
[step.service]
command = ["sh", "setup.sh"]
env = {{ GOENV = "{}/step-settings" }}
[target.check]
runner = "command"
needs = ["service"]
command = ["true"]
env = {{ GOENV = "off" }}
container-images = ["fixture:1"]
"#,
            dir.display()
        )
    });
    guard.write("image", "bad");
    guard.write("step-settings", "GOFLAGS=-p=2\n");
    let (doc, code) = guard.check(&["check"]);
    assert_eq!(code, 0, "{doc}");
    let (again, _) = guard.check(&["check"]);
    assert!(!again["targets"][0]["reused"].is_null(), "{again}");
    guard.write("step-settings", "GOFLAGS=-p=2 -tags=integration\n");
    let (doc, code) = guard.check(&["check"]);
    assert_eq!(code, 3, "{doc}");
    assert_eq!(doc["steps"][0]["passed"], false, "{doc}");
    assert_eq!(guard.probes(), 3);
}

#[test]
fn guard_defaults_only_ask_once_for_all_files() {
    let files = r#"  files:
    type: test
    each: ['*.sh']
    run: [sh, -c, 'test "$GOFLAGS" = "-count=1 -p=2"', '{file}']
"#;
    let guard = Service::new(files);
    guard.write("settings", "GOFLAGS=-p=2\n");
    let (doc, code) = guard.check(&["app.files"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_eq!(guard.probes(), 1);
}

mod not_text;
mod shims;
