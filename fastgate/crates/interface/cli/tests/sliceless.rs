//! Resources where the system gives a run no slice. macOS runs those that need none. Linux with
//! systemd hidden refuses them all, because nothing there proves that a private folder is unused.
use fastgate_base::test_git::git;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const READY: &str =
    "ready:\n  - run: [sh, -c, 'echo \"DATA=$FASTGATE_DIR/data\" > \"$FASTGATE_ENV\"']\n";

struct Place(tempfile::TempDir);

impl Place {
    /// A project whose targets `a` and `b` both use one resource and run `test`.
    fn new(resource: &str, test: &str) -> Self {
        let target = "runner='command'\ncommand=['sh','test.sh']";
        let targets = format!("[target.a]\n{target}\n[target.b]\n{target}\n");
        Self::of(resource, &targets, &[("test.sh", test)])
    }

    /// A project whose `targets` use one resource. `MARKS` in a text is the file that
    /// [`Place::marks`] reads.
    fn of(resource: &str, targets: &str, files: &[(&str, &str)]) -> Self {
        let place = Self(tempfile::tempdir().expect("test folder"));
        for folder in ["home", "queue"] {
            fs::create_dir(place.path(folder)).expect("fixture folder");
        }
        let boundary = format!("paths=['**']\nresources=['web']\n{targets}");
        let config = [
            ("fastgate.toml", ""),
            (".fastgate/resources/web.yaml", resource),
            (".fastgate/boundaries/api.toml", &boundary),
        ];
        let marks = place.path("marks");
        for (name, text) in config.iter().chain(files) {
            let path = place.path("project").join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("fixture folder");
            let text = text.replace("MARKS", marks.to_str().expect("path"));
            fs::write(path, text).expect("fixture file");
        }
        let project = place.path("project");
        git(&project, &["init", "-q"]);
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-qm", "fixture"]);
        place
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// The marks the commands left, one line each.
    fn marks(&self) -> Vec<String> {
        let text = fs::read_to_string(self.path("marks")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn run(&self, targets: &[&str], env: &[(&str, PathBuf)]) -> (Option<i32>, Value) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fastgate"));
        crate::common::fixture_admission(&mut command);
        let out = command
            .arg("run")
            .args(targets)
            .arg("--json")
            .current_dir(self.path("project"))
            .env("FASTGATE_HOME", self.path("home"))
            .env("FASTGATE_PRIVATE_QUEUE", self.path("queue"))
            .env("FG_TEST_RUNTIME", self.path("queue"))
            .envs(env.iter().map(|(name, value)| (name, value)))
            .output()
            .expect("fastgate starts");
        let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| {
            let err = String::from_utf8_lossy(&out.stderr);
            panic!("{why}: {err}")
        });
        (out.status.code(), doc)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    const SECRET: &str = "sliceless-secret";

    #[test]
    fn each_test_gets_its_own_files_and_an_unchanged_one_starts_nothing() {
        let resource = format!(
            "inputs: []\nprepare:\n  - run: [sh, -c, 'echo seed > \"$FASTGATE_PREPARED/seed\"']\nstart:\n  - run: [sh, -c, 'cp \"$FASTGATE_PREPARED/seed\" \"$FASTGATE_DIR/data\"']\n{READY}stop: []\n"
        );
        let test = "set -eu\ncat \"$DATA\"\necho \"$DATA\" >> 'MARKS'\n";
        let place = Place::new(&resource, test);
        let (code, doc) = place.run(&["a", "b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        let marks = place.marks();
        assert_eq!(marks.len(), 2);
        assert_ne!(marks[0], marks[1]);
        assert!(marks.iter().all(|file| !PathBuf::from(file).exists()));
        let (code, doc) = place.run(&["a", "b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        assert_eq!(place.marks(), marks);
    }

    #[test]
    fn a_failed_start_shows_its_lines_and_starts_no_test() {
        let resource = format!(
            "inputs: []\nstart:\n  - run: [sh, -c, 'echo \"token $API_TOKEN\"; echo port in use >&2; exit 3']\n    env: {{API_TOKEN: {SECRET}}}\nstop: []\n"
        );
        let place = Place::new(&resource, "touch 'MARKS'\n");
        let (code, doc) = place.run(&["a"], &[]);
        let text = doc.to_string();
        assert_eq!(code, Some(3), "{doc:#}");
        assert!(text.contains("resource command failed at"), "{doc:#}");
        assert!(text.contains("port in use") && text.contains("token [redacted]"));
        assert!(!text.contains(SECRET) && !place.path("marks").exists());
    }

    /// Each Rust case and each file of a `per-file` command dirties a copy that no other one sees.
    #[test]
    fn each_rust_case_and_each_file_gets_its_own_copy() {
        const CASES: &str = r#"#[cfg(test)]
mod tests {
    fn check(name: &str) {
        use std::{env::var, fs, io::Write};
        let path = var("DATA").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), name);
        fs::write(&path, "dirty").unwrap();
        let mut marks = fs::OpenOptions::new().create(true).append(true).open("MARKS").unwrap();
        writeln!(marks, "{path}").unwrap();
    }
    #[test]
    fn one() { check("tests::one") }
    #[test]
    fn two() { check("tests::two") }
}
"#;
        let resource = format!(
            "inputs: []\nstart:\n  - run: [sh, -c, 'test ! -e \"$FASTGATE_DIR/data\"; echo \"$FASTGATE_CASE\" > \"$FASTGATE_DIR/data\"']\n{READY}stop: []\n"
        );
        let targets = "[target.a]\nrunner='rust'\nlib=true\n[target.b]\nrunner='command'\nper-file={files=['cases/*.txt'],command=['sh','file.sh','{file}']}\n";
        let script = "set -eu\ntest \"$(cat \"$DATA\")\" = \"${1#$PWD/}\"\necho dirty > \"$DATA\"\necho \"$DATA\" >> 'MARKS'\n";
        let manifest = "[package]\nname = \"cases\"\nversion = \"0.0.0\"\nedition = \"2024\"\n";
        let lock = "version = 4\n\n[[package]]\nname = \"cases\"\nversion = \"0.0.0\"\n";
        let files = [
            ("Cargo.toml", manifest),
            ("Cargo.lock", lock),
            (".gitignore", "/target/\n"),
            ("src/lib.rs", CASES),
            ("file.sh", script),
            ("cases/one.txt", "one"),
            ("cases/two.txt", "two"),
        ];
        let place = Place::of(&resource, targets, &files);
        let (code, doc) = place.run(&["a", "b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        let mut marks = place.marks();
        assert!(marks.iter().all(|file| !PathBuf::from(file).exists()));
        marks.sort();
        marks.dedup();
        assert_eq!(marks.len(), 4, "{marks:?}");
    }

    /// A private server for each test, and one that the whole run shares.
    #[test]
    fn a_supervised_server_lives_as_long_as_the_tests_that_use_it() {
        for (share, servers) in [("per-worker", 2), ("run", 1)] {
            let resource = format!(
                "inputs: []\nshare: {share}\nstart:\n  - run: [sh, -c, 'echo $$ > \"$FASTGATE_DIR/data\"; exec sleep 60']\n    background: true\nready:\n  - run: [sh, -c, 'until [ -s \"$FASTGATE_DIR/data\" ]; do sleep 0.1; done; read -r pid < \"$FASTGATE_DIR/data\"; echo \"SERVER=$pid\" > \"$FASTGATE_ENV\"']\nstop: []\n"
            );
            let test = "set -eu\nkill -0 \"$SERVER\"\necho \"$SERVER\" >> 'MARKS'\n";
            let place = Place::new(&resource, test);
            let (code, doc) = place.run(&["a", "b"], &[]);
            assert_eq!(code, Some(0), "{share}: {doc:#}");
            let mut marks = place.marks();
            assert_eq!(marks.len(), 2);
            for pid in &marks {
                let look = Command::new("kill").args(["-0", pid]).output();
                let look = look.expect("kill starts");
                assert!(!look.status.success(), "{share}: server {pid} lives");
            }
            marks.sort();
            marks.dedup();
            assert_eq!(marks.len(), servers, "{share}");
        }
    }

    #[test]
    fn a_stop_command_and_a_kept_service_are_refused_before_anything_starts() {
        let start = "start:\n  - run: [touch, 'MARKS']\n";
        let kept = "prepare:\n  - run: [touch, 'MARKS']\nrelease:\n  - run: ['true']\n";
        for (kept, stop) in [("", "stop:\n  - run: ['true']\n"), (kept, "stop: []\n")] {
            let resource = format!("inputs: []\n{kept}{start}{READY}{stop}");
            let place = Place::new(&resource, "touch 'MARKS'\n");
            let (code, doc) = place.run(&["a"], &[]);
            let text = doc.to_string();
            assert_eq!(code, Some(3), "{doc:#}");
            assert!(text.contains("need Linux with systemd"), "{doc:#}");
            assert!(text.contains("FG6024"), "{doc:#}");
            assert!(!place.path("marks").exists(), "{doc:#}");
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    /// What hides the user's systemd manager: no `systemd-run` to find and no socket to reach.
    fn hidden(place: &Place) -> Vec<(&'static str, PathBuf)> {
        let bin = place.path("bin");
        fs::create_dir(&bin).expect("fixture folder");
        for tool in ["sh", "git", "touch"] {
            let path = std::env::var_os("PATH").expect("PATH");
            let found = std::env::split_paths(&path)
                .map(|dir| dir.join(tool))
                .find(|path| path.is_file())
                .unwrap_or_else(|| panic!("host tool `{tool}`"));
            std::os::unix::fs::symlink(found, bin.join(tool)).expect("link tool");
        }
        vec![
            ("FASTGATE_GUARD", "off".into()),
            ("PATH", bin),
            ("XDG_RUNTIME_DIR", place.path("queue")),
            (
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent/no-bus".into(),
            ),
        ]
    }

    #[test]
    fn without_a_slice_even_plain_files_are_refused() {
        let resource = format!("inputs: []\nstart:\n  - run: [touch, 'MARKS']\n{READY}stop: []\n");
        let place = Place::new(&resource, "touch 'MARKS'\n");
        let (code, doc) = place.run(&["a"], &hidden(&place));
        assert_eq!(code, Some(3), "{doc:#}");
        let why = "external memory requires an owned root run slice";
        assert!(doc.to_string().contains(why), "{doc:#}");
        assert!(place.marks().is_empty() && !place.path("marks").exists());
    }
}
