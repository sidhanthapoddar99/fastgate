//! Only the private Go settings file enables the integration test.
use super::{Sample, Value, fixture, fs, project};
use crate::common;
use std::ffi::OsStr;
use std::path::Path;

struct Service {
    dir: tempfile::TempDir,
    sample: Sample,
    path: String,
}

impl Service {
    fn new(config: impl FnOnce(&Path) -> String) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture::shim(
            dir.path(),
            "go",
            &format!("echo \"$* $GOFLAGS\" >> '{}/calls'", dir.path().display()),
        );
        fixture::container_step(dir.path());
        let sample =
            project("package fixture\nimport \"testing\"\nfunc TestPlain(t *testing.T) {}\n");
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
        common::write_project(root.join("fastgate.toml"), config(dir.path())).unwrap();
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
    Service::new(|_| {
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
fn guard_defaults_preserve_tags_under_empty_flags() {
    let guard = guarded("env = { GOFLAGS = '' }");
    guard.write("image", "bad");
    guard.write("settings", "GOFLAGS=-p=2 -tags=integration\n");
    let (doc, code) = guard.check(&["check"]);
    assert_eq!(code, 1, "{doc}");
    assert_eq!(guard.probes(), 1);
}

#[test]
fn guard_defaults_respect_explicit_flags_without_a_probe() {
    let guard = guarded("env = { GOFLAGS = '-p=2' }");
    guard.write("image", "bad");
    guard.write("settings", "GOFLAGS=-p=2 -tags=integration\n");
    let (doc, code) = guard.check(&["check"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(guard.probes(), 0);
}

#[test]
fn guard_defaults_are_shared_across_independent_workers() {
    let guard = Service::new(|_| {
        ["one", "two"].map(|name| format!(
        "[target.{name}]\nrunner = 'command'\ncache-inputs = 'never'\ncommand = ['go', 'test', './...']\n"
    )).join("")
    });
    guard.write("settings", "GOFLAGS=-p=2\n");
    let (doc, code) = guard.check(&["one", "two"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(guard.probes(), 1);
}

#[test]
fn guard_defaults_are_skipped_on_ordinary_commands() {
    let guard = Service::new(|_| {
        "[target.plain]\nrunner = 'command'\ncommand = ['go', 'test', './...']\n".into()
    });
    guard.write("settings", "GOFLAGS=-p=2\n");
    let (doc, code) = guard.check(&["plain"]);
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
    let guard = Service::new(|dir| {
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
    let guard = Service::new(|_| {
        r#"
[target.files]
runner = "command"
cache-inputs = "never"
per-file = { files = ["*.sh"], command = ["sh", "-c", 'test "$GOFLAGS" = "-count=1 -p=2"', "{file}"] }
"#.into()
    });
    guard.write("settings", "GOFLAGS=-p=2\n");
    let (doc, code) = guard.check(&["files"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_eq!(guard.probes(), 1);
}

#[test]
fn guard_defaults_do_not_require_go_for_other_commands() {
    let guard = Service::new(|dir| {
        format!(
            r#"
[target.plain]
runner = "command"
cache-inputs = "never"
command = ["/bin/sh", "-c", "exit 0"]
env = {{ PATH = "{}" }}
"#,
            dir.display()
        )
    });
    let (doc, code) = guard.check(&["plain"]);
    assert_eq!(code, 0, "{doc}");
    assert!(!guard.dir.path().join("calls").exists());
}

#[test]
fn guard_defaults_use_the_named_go_outside_path() {
    let guard = Service::new(|dir| {
        format!(
            r#"
[target.check]
runner = "command"
cache-inputs = "never"
command = ["{}/bin/go", "test", "./..."]
env = {{ PATH = "{}:/bin", CGO_ENABLED = "0" }}
"#,
            dir.display(),
            dir.display()
        )
    });
    guard.write("settings", "GOFLAGS=-p=2 -tags=integration\n");
    guard.write("response", "good");
    let (first, code) = guard.check(&["check"]);
    assert_eq!(code, 0, "{first}");
    guard.write("response", "bad");
    let (second, code) = guard.check(&["check"]);
    assert_eq!(code, 1, "{second}");
    assert_eq!(guard.probes(), 2);
}

mod not_text;
mod shims;
