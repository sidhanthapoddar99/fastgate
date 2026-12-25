//! Resources where the system gives a run no slice. macOS runs those that need none. Linux with
//! systemd hidden refuses them all, because nothing there proves that a private folder is unused.
use fastgate_base::test_git::git;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Place(tempfile::TempDir);

impl Place {
    /// A project whose checks `api.a` and `api.b` both use one resource (`uses`) and run `test`.
    fn new(service: &str, uses: &str, test: &str) -> Self {
        let boundary = format!(
            "\
paths: ['**']
custom:
  a: {{ type: test, run: [sh, test.sh], reads: [], resources: [{uses}] }}
  b: {{ type: test, run: [sh, test.sh], reads: [], resources: [{uses}] }}
"
        );
        Self::of(service, &boundary, &[("test.sh", test)])
    }

    /// A project whose `boundary` uses one resource `web.main`. `MARKS` in a text is the file that
    /// [`Place::marks`] reads.
    fn of(service: &str, boundary: &str, files: &[(&str, &str)]) -> Self {
        let place = Self(tempfile::tempdir().expect("test folder"));
        for folder in ["home", "queue"] {
            fs::create_dir(place.path(folder)).expect("fixture folder");
        }
        let resource = format!("services:\n  main:\n{service}");
        let config = [
            (".fastgate/fastgate.yaml", ""),
            (".fastgate/resources/web.yaml", resource.as_str()),
            (".fastgate/boundaries/api.yaml", boundary),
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
        crate::limits::fixture_admission(&mut command);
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
    const WATCHED: &str =
        "    run:\n      - { run: [sh, -c, 'exec sleep 60'], background: true }\n";
    const FRESH_COPY: &str = "\
    refresh:
      run: [sh, -c, 'f=$(mktemp \"$DATA_DIR/copy.XXXXXX\"); echo seed > \"$f\"; echo \"DATA=$f\" > \"$FASTGATE_ENV\"']
";
    const EACH_BOUNDARY: &str = "\
paths: ['**']
language: rust
lint: false
format: false
typecheck: false
test:
  a:
    programs: [lib]
    resources: [web.main: { refresh: each-test }]
custom:
  b:
    type: test
    each: ['cases/*.txt']
    run: [sh, file.sh, '{file}']
    reads: []
    resources: [web.main: { refresh: each-test }]
";
    const CASES: &str = r#"#[cfg(test)]
mod tests {
    fn check() {
        use std::{env::var, fs, io::Write};
        let path = var("DATA").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().trim(), "seed");
        fs::write(&path, "dirty").unwrap();
        let mut marks = fs::OpenOptions::new().create(true).append(true).open("MARKS").unwrap();
        writeln!(marks, "{path}").unwrap();
    }
    #[test]
    fn one() { check() }
    #[test]
    fn two() { check() }
}
"#;

    #[test]
    fn each_test_gets_its_own_files_and_an_unchanged_one_starts_nothing() {
        let resource = format!(
            "    request: {{ DATA_DIR: folder }}\n    reads: []\n{WATCHED}    ready: ['true']\n{FRESH_COPY}    export: [DATA]\n"
        );
        let test = "set -eu\ntest \"$(cat \"$DATA\")\" = seed\necho \"$DATA\" >> 'MARKS'\n";
        let place = Place::new(&resource, "web.main: { refresh: true }", test);
        let (code, doc) = place.run(&["api.a", "api.b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        let marks = place.marks();
        assert_eq!(marks.len(), 2);
        assert_ne!(marks[0], marks[1]);
        assert!(marks.iter().all(|file| !PathBuf::from(file).exists()));
        let (code, doc) = place.run(&["api.a", "api.b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        assert_eq!(place.marks(), marks);
    }

    #[test]
    fn a_failed_start_shows_its_lines_and_starts_no_test() {
        let resource = format!(
            "    reads: []\n    env: {{ API_TOKEN: {SECRET} }}\n{WATCHED}      - [sh, -c, 'echo \"token $API_TOKEN\"; echo port in use >&2; exit 3']\n    ready: ['true']\n"
        );
        let place = Place::new(&resource, "web.main", "touch 'MARKS'\n");
        let (code, doc) = place.run(&["api.a"], &[]);
        let text = doc.to_string();
        assert_eq!(code, Some(3), "{doc:#}");
        assert!(text.contains("port in use") && text.contains("token [redacted]"));
        assert!(!text.contains(SECRET) && !place.path("marks").exists());
    }

    /// Each Rust case and each file of an `each` command dirties a copy that no other one sees.
    #[test]
    fn each_rust_case_and_each_file_gets_its_own_copy() {
        let resource = format!(
            "    request: {{ DATA_DIR: folder }}\n    reads: []\n{WATCHED}    ready: ['true']\n{FRESH_COPY}    export: [DATA]\n"
        );
        let script = "set -eu\ntest \"$(cat \"$DATA\")\" = seed\necho dirty > \"$DATA\"\necho \"$DATA\" >> 'MARKS'\n";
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
        let place = Place::of(&resource, EACH_BOUNDARY, &files);
        let (code, doc) = place.run(&["api.a", "api.b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        let mut marks = place.marks();
        assert!(marks.iter().all(|file| !PathBuf::from(file).exists()));
        marks.sort();
        marks.dedup();
        assert_eq!(marks.len(), 4, "{marks:?}");
    }

    /// A `background: true` server lives as long as the tests that use it and is gone afterwards.
    #[test]
    fn a_supervised_server_lives_as_long_as_the_tests_that_use_it() {
        let resource = "\
    request: { DATA_DIR: folder }
    reads: []
    run:
      - { run: [sh, -c, 'echo $$ > \"$DATA_DIR/pid\"; exec sleep 60'], background: true }
      - [sh, -c, 'until [ -s \"$DATA_DIR/pid\" ]; do sleep 0.05; done; read -r pid < \"$DATA_DIR/pid\"; echo \"SERVER=$pid\" > \"$FASTGATE_ENV\"']
    ready: [sh, -c, 'kill -0 \"$SERVER\"']
    export: [SERVER]
";
        let test = "set -eu\nkill -0 \"$SERVER\"\necho \"$SERVER\" >> 'MARKS'\n";
        let place = Place::new(resource, "web.main", test);
        let (code, doc) = place.run(&["api.a", "api.b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        let mut marks = place.marks();
        assert_eq!(marks.len(), 2);
        for pid in &marks {
            let look = Command::new("kill").args(["-0", pid]).output();
            assert!(
                !look.expect("kill starts").status.success(),
                "server {pid} lives"
            );
        }
        marks.sort();
        marks.dedup();
        assert_eq!(marks.len(), 1, "{marks:?}");
    }

    #[test]
    fn a_stop_command_and_a_kept_service_are_refused_before_anything_starts() {
        let kept = "    request: { DATA_DIR: folder }\n    reads: []\n    run: [touch, 'MARKS']\n    ready: ['true']\n    cleanup: ['true']\n";
        let no_bg = "    request: { DATA_DIR: folder }\n    reads: []\n    run: [touch, 'MARKS']\n    ready: ['true']\n";
        let refresh_cleanup = format!(
            "    request: {{ DATA_DIR: folder }}\n    reads: []\n{WATCHED}    ready: ['true']\n    refresh:\n      run: [touch, 'MARKS']\n      cleanup: ['true']\n"
        );
        for (resource, uses) in [
            (kept, "web.main"),
            (no_bg, "web.main"),
            (refresh_cleanup.as_str(), "web.main: { refresh: true }"),
        ] {
            let place = Place::new(resource, uses, "touch 'MARKS'\n");
            let (code, doc) = place.run(&["api.a"], &[]);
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

    /// What hides the user's systemd manager: no `busctl` to find and no socket to reach.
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
        let resource = "    request: { DATA_DIR: folder }\n    reads: []\n    run: [touch, 'MARKS']\n    ready: ['true']\n";
        let place = Place::new(resource, "web.main", "touch 'MARKS'\n");
        let (code, doc) = place.run(&["api.a"], &hidden(&place));
        assert_eq!(code, Some(3), "{doc:#}");
        let why = "external memory requires an owned root run slice";
        assert!(doc.to_string().contains(why), "{doc:#}");
        assert!(place.marks().is_empty() && !place.path("marks").exists());
    }
}
