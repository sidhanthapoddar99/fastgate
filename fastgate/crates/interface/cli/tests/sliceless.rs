//! Resources where the system gives a run no slice. macOS runs those that need none. Linux with
//! systemd hidden refuses them all, because nothing there proves that a private folder is unused.
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[cfg(target_os = "macos")]
const SECRET: &str = "sliceless-secret";
const READY: &str =
    "ready:\n  - run: [sh, -c, 'echo \"DATA=$FASTGATE_DIR/data\" > \"$FASTGATE_ENV\"']\n";
const TOOLS: [&str; 8] = ["sh", "git", "cp", "cat", "sleep", "touch", "mv", "env"];

struct Place {
    base: tempfile::TempDir,
}

impl Place {
    /// A project whose targets `a` and `b` both use one resource and run `test`.
    fn new(resource: &str, test: &str) -> Self {
        let base = tempfile::tempdir().expect("test folder");
        let place = Self { base };
        for folder in ["home", "queue", "bin"] {
            fs::create_dir(place.path(folder)).expect("fixture folder");
        }
        for tool in TOOLS {
            let found = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .map(|dir| dir.join(tool))
                .find(|path| path.is_file())
                .unwrap_or_else(|| panic!("host tool `{tool}`"));
            std::os::unix::fs::symlink(found, place.path("bin").join(tool)).expect("link tool");
        }
        place.write("fastgate.toml", "");
        place.write("test.sh", test);
        place.write(".fastgate/resources/web.yaml", resource);
        let target = "runner='command'\ncommand=['sh','test.sh']";
        place.write(
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['**']\nresources=['web']\n[target.a]\n{target}\n[target.b]\n{target}\n"
            ),
        );
        for args in [
            &["init", "-q"][..],
            &["add", "-A"],
            &["commit", "-qm", "fixture"],
        ] {
            let done = Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(args)
                .current_dir(place.path("project"))
                .status()
                .expect("git starts");
            assert!(done.success());
        }
        place
    }

    fn path(&self, name: &str) -> PathBuf {
        self.base.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path("project").join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("fixture folder");
        fs::write(path, text).expect("fixture file");
    }

    /// The marks the commands left, one line each.
    fn marks(&self) -> Vec<String> {
        let text = fs::read_to_string(self.path("marks")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn run(&self, targets: &[&str]) -> (Option<i32>, Value) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_fastgate"));
        cmd.arg("run").args(targets).arg("--json");
        cmd.current_dir(self.path("project"))
            .env("FASTGATE_HOME", self.path("home"))
            .env("FASTGATE_PRIVATE_QUEUE", self.path("queue"))
            .env("FG_TEST_RUNTIME", self.path("queue"));
        if cfg!(target_os = "linux") {
            cmd.env("FASTGATE_GUARD", "off")
                .env("PATH", self.path("bin"))
                .env("XDG_RUNTIME_DIR", self.path("queue"))
                .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/no-bus");
        }
        let out = cmd.output().expect("fastgate starts");
        let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| {
            let (out, err) = (&out.stdout, &out.stderr);
            let text = [String::from_utf8_lossy(out), String::from_utf8_lossy(err)].concat();
            panic!("{why}: {text}")
        });
        (out.status.code(), doc)
    }
}

/// `text` with the file that `Place::marks` reads in place of `MARKS`.
fn marked(text: &str, build: impl FnOnce(&str) -> Place) -> Place {
    let place = build(text);
    let marks = place.path("marks");
    for name in ["test.sh", ".fastgate/resources/web.yaml"] {
        let path = place.path("project").join(name);
        let text = fs::read_to_string(&path).expect("fixture file");
        fs::write(path, text.replace("MARKS", marks.to_str().expect("path"))).expect("fixture");
    }
    let done = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["commit", "-qam", "marks"])
        .current_dir(place.path("project"))
        .status()
        .expect("git starts");
    assert!(done.success() || !text.contains("MARKS"));
    place
}

fn place(resource: &str, test: &str) -> Place {
    marked(resource, |text| Place::new(text, test))
}

#[cfg(target_os = "macos")]
#[test]
fn each_test_gets_its_own_files_and_an_unchanged_one_starts_nothing() {
    let resource = format!(
        "inputs: []\nprepare:\n  - run: [sh, -c, 'echo seed > \"$FASTGATE_PREPARED/seed\"']\nstart:\n  - run: [sh, -c, 'cp \"$FASTGATE_PREPARED/seed\" \"$FASTGATE_DIR/data\"']\n{READY}stop: []\n"
    );
    let place = place(
        &resource,
        "set -eu\ncat \"$DATA\"\necho \"$DATA\" >> 'MARKS'\n",
    );
    let (code, doc) = place.run(&["a", "b"]);
    assert_eq!(code, Some(0), "{doc:#}");
    let marks = place.marks();
    assert_eq!(marks.len(), 2);
    assert_ne!(marks[0], marks[1]);
    assert!(
        marks
            .iter()
            .all(|file| !std::path::Path::new(file).exists())
    );
    let (code, doc) = place.run(&["a", "b"]);
    assert_eq!(code, Some(0), "{doc:#}");
    assert_eq!(place.marks(), marks);
}

#[cfg(target_os = "macos")]
#[test]
fn a_failed_start_shows_its_lines_and_starts_no_test() {
    let resource = format!(
        "inputs: []\nstart:\n  - run: [sh, -c, 'echo \"token $API_TOKEN\"; echo port in use >&2; exit 3']\n    env: {{API_TOKEN: {SECRET}}}\nstop: []\n"
    );
    let place = place(&resource, "touch 'MARKS'\n");
    let (code, doc) = place.run(&["a"]);
    let text = doc.to_string();
    assert_eq!(code, Some(3), "{doc:#}");
    assert!(text.contains("resource command failed at"), "{doc:#}");
    assert!(text.contains("port in use") && text.contains("token [redacted]"));
    assert!(!text.contains(SECRET) && !place.path("marks").exists());
}

/// A private server for each test, and one that the whole run shares.
#[cfg(target_os = "macos")]
#[test]
fn a_supervised_server_lives_as_long_as_the_tests_that_use_it() {
    for (share, servers) in [("per-worker", 2), ("run", 1)] {
        let resource = format!(
            "inputs: []\nshare: {share}\nstart:\n  - run: [sh, -c, 'echo $$ > \"$FASTGATE_DIR/data\"; exec sleep 60']\n    background: true\nready:\n  - run: [sh, -c, 'until [ -s \"$FASTGATE_DIR/data\" ]; do sleep 0.1; done; read -r pid < \"$FASTGATE_DIR/data\"; echo \"SERVER=$pid\" > \"$FASTGATE_ENV\"']\nstop: []\n"
        );
        let place = place(
            &resource,
            "set -eu\nkill -0 \"$SERVER\"\necho \"$SERVER\" >> 'MARKS'\n",
        );
        let (code, doc) = place.run(&["a", "b"]);
        let mut marks = place.marks();
        assert_eq!(code, Some(0), "{share}: {doc:#}");
        assert_eq!(marks.len(), 2);
        for pid in &marks {
            let gone = Command::new("sh")
                .args(["-c", &format!("kill -0 {pid}")])
                .output();
            assert!(
                !gone.expect("sh starts").status.success(),
                "{share}: server {pid} lives"
            );
        }
        marks.sort();
        marks.dedup();
        assert_eq!(marks.len(), servers, "{share}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_stop_command_and_a_kept_service_are_refused_before_anything_starts() {
    let start = "start:\n  - run: [touch, 'MARKS']\n";
    let kept = "prepare:\n  - run: [touch, 'MARKS']\nrelease:\n  - run: ['true']\n";
    for (kept, stop) in [("", "stop:\n  - run: ['true']\n"), (kept, "stop: []\n")] {
        let resource = format!("inputs: []\n{kept}{start}{READY}{stop}");
        let place = place(&resource, "touch 'MARKS'\n");
        let (code, doc) = place.run(&["a"]);
        assert_eq!(code, Some(3), "{doc:#}");
        assert!(
            doc.to_string().contains("need Linux with systemd"),
            "{doc:#}"
        );
        assert!(!place.path("marks").exists(), "{doc:#}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_without_a_slice_refuses_even_plain_files() {
    let resource = format!("inputs: []\nstart:\n  - run: [touch, 'MARKS']\n{READY}stop: []\n");
    let place = place(&resource, "touch 'MARKS'\n");
    let (code, doc) = place.run(&["a"]);
    assert_eq!(code, Some(3), "{doc:#}");
    let why = "external memory requires an owned root run slice";
    assert!(doc.to_string().contains(why), "{doc:#}");
    assert!(!place.path("marks").exists());
}
