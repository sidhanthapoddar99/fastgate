//! Resources where the system gives a run no slice. macOS shows in another way that a killed run is
//! gone. Linux with systemd hidden refuses them all, because nothing there proves that a private
//! folder is unused.
use fastgate_base::test_git::git;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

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

    fn fastgate(&self, args: &[&str], env: &[(&str, PathBuf)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fastgate"));
        crate::limits::fixture_admission(&mut command);
        command
            .args(args)
            .current_dir(self.path("project"))
            .env("FASTGATE_HOME", self.path("home"))
            .env("FASTGATE_PRIVATE_QUEUE", self.path("queue"))
            .env("FG_TEST_RUNTIME", self.path("queue"))
            .envs(env.iter().map(|(name, value)| (name, value)))
            .output()
            .expect("fastgate starts")
    }

    fn json(&self, args: &[&str], env: &[(&str, PathBuf)]) -> (Option<i32>, Value) {
        let out = self.fastgate(&[args, &["--json"]].concat(), env);
        let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| {
            let err = String::from_utf8_lossy(&out.stderr);
            panic!("{why}: {err}")
        });
        (out.status.code(), doc)
    }

    fn run(&self, targets: &[&str], env: &[(&str, PathBuf)]) -> (Option<i32>, Value) {
        self.json(&[&["run", "--only", "tests"], targets].concat(), env)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    const SECRET: &str = "sliceless-secret";
    const WATCHED: &str =
        "    run:\n      - { run: [sh, -c, 'exec sleep 60'], background: true }\n";
    /// Each test asks for a copy of its own, as a Rust case and as a file of an `each` command.
    const EACH_BOUNDARY: &str = "\
paths: ['**']
custom:
  a: { type: test, run: [sh, test.sh], reads: [], resources: [web.main: { refresh: true }] }
  b:
    type: test
    each: ['cases/*.txt']
    run: [sh, test.sh, '{file}']
    reads: []
    resources: [web.main: { refresh: each-test }]
";

    /// The files of a service last as long as its program, and an unchanged check starts neither.
    #[test]
    fn the_checks_of_a_run_share_a_service_s_files_and_an_unchanged_one_starts_nothing() {
        let resource = format!(
            "    request: {{ DATA_DIR: folder }}\n    reads: []\n{WATCHED}      - [sh, -c, 'echo seed > \"$DATA_DIR/data\"; echo \"DATA=$DATA_DIR/data\" > \"$FASTGATE_ENV\"']\n    ready: ['true']\n    export: [DATA]\n"
        );
        let test = "set -eu\ntest \"$(cat \"$DATA\")\" = seed\necho \"$DATA\" >> 'MARKS'\n";
        let place = Place::new(&resource, "web.main", test);
        let (code, doc) = place.run(&["api.a", "api.b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        let marks = place.marks();
        assert_eq!(marks.len(), 2, "{marks:?}");
        assert_eq!(marks[0], marks[1]);
        assert!(!PathBuf::from(&marks[0]).exists(), "{marks:?}");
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

    /// A program in the background belongs to the whole run, so it gives no fresh copy. Config
    /// loading refuses `refresh` on it with one line saying what to write instead, and starts no test.
    #[test]
    fn a_fresh_copy_of_a_program_in_the_background_is_refused() {
        let resource = format!(
            "    request: {{ DATA_DIR: folder }}\n    reads: []\n{WATCHED}    ready: ['true']\n    refresh:\n      run: ['true']\n"
        );
        let files = [("test.sh", "touch 'MARKS'\n"), ("cases/one.txt", "one")];
        let place = Place::of(&resource, EACH_BOUNDARY, &files);
        for check in ["api.a", "api.b"] {
            let (code, doc) = place.run(&[check], &[]);
            assert_eq!(code, Some(2), "{doc:#}");
            let text = doc.to_string();
            assert!(text.contains("FG2013"), "{doc:#}");
            assert!(text.contains("background: true"), "{doc:#}");
            assert!(text.contains("`run` and `cleanup`"), "{doc:#}");
            assert!(place.marks().is_empty() && !place.path("marks").exists());
        }
    }

    /// A `background: true` server lives as long as the tests that use it and is gone afterwards.
    #[test]
    fn a_supervised_server_lives_as_long_as_the_tests_that_use_it() {
        let resource = "    request: { DATA_DIR: folder }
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

    /// Ends every service that nobody uses.
    #[track_caller]
    fn collected(place: &Place) {
        let (code, doc) = place.json(&["resources", "gc"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        let (_, left) = place.json(&["resources", "status"], &[]);
        assert_eq!(left["resources"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn a_service_stays_on_between_runs_until_its_cleanup() {
        let cleanup = "    cleanup: [sh, -c, 'echo stop >> \"MARKS\"']\n";
        for (cleanup, end) in [(cleanup, &["stop"][..]), ("", &[])] {
            let resource = format!(
                "    reads: []\n    run: [sh, -c, 'echo start >> \"MARKS\"']\n    ready: ['true']\n{cleanup}"
            );
            let place = Place::new(&resource, "web.main", "echo test >> 'MARKS'\n");
            for _ in 0..2 {
                let (code, doc) = place.run(&["api.a", "api.b", "--no-cache"], &[]);
                assert_eq!(code, Some(0), "{doc:#}");
            }
            collected(&place);
            let all = [&["start", "test", "test", "test", "test"], end].concat();
            assert_eq!(place.marks(), all);
        }
    }

    const COPIED: &str = "    reads: []
    run: [sh, -c, 'echo start >> \"MARKS\"']
    ready: ['true']
    refresh:
      run: [sh, -c, 'id=$(uuidgen); echo \"COPY=$id\" > \"$FASTGATE_ENV\"; echo \"make $id\" >> \"MARKS\"']
      cleanup: [sh, -c, 'echo \"drop $COPY\" >> \"MARKS\"']
    cleanup: [sh, -c, 'echo stop >> \"MARKS\"']
    export: [COPY]
";

    /// The words after `word` in the marks, in order.
    fn after(place: &Place, word: &str) -> Vec<String> {
        let marks = place.marks().into_iter();
        let own = marks.filter_map(|line| Some(line.strip_prefix(word)?.trim().to_owned()));
        let mut own: Vec<_> = own.collect();
        own.sort();
        own
    }

    #[test]
    fn each_test_gets_a_copy_of_its_own_that_ends_with_it() {
        let files = [
            ("test.sh", "echo \"test $COPY\" >> 'MARKS'\n"),
            ("cases/one.txt", "one"),
            ("cases/two.txt", "two"),
        ];
        let place = Place::of(COPIED, EACH_BOUNDARY, &files);
        let (code, doc) = place.run(&["api.b"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        let used = after(&place, "test ");
        assert!(used.len() == 2 && used[0] != used[1], "{used:?}");
        assert_eq!(after(&place, "make "), after(&place, "drop "));
        collected(&place);
        assert_eq!(place.marks().last().map(String::as_str), Some("stop"));
        assert_eq!(after(&place, "start").len(), 1);
    }

    /// Its test kills every fastgate above it, so none of them ends anything, and then goes on.
    fn killed_in_its_test() -> Place {
        let test = "set -eu
echo \"test $COPY\" >> 'MARKS'
rm 'MARKS.kill' 2> /dev/null || exit 0
above= pid=$PPID
while case $(ps -o comm= -p \"$pid\") in */fastgate) true ;; *) false ;; esac; do
  above=\"$above $pid\" pid=$(ps -o ppid= -p \"$pid\" | tr -d ' ')
done
echo $$ > 'MARKS.pid'
kill -KILL $above
exec sleep 300
";
        let files = [("test.sh", test), ("cases/one.txt", "one")];
        let place = Place::of(COPIED, EACH_BOUNDARY, &files);
        fs::write(place.path("marks.kill"), "").expect("fixture file");
        let killed = place.fastgate(&["run", "api.a"], &[]);
        assert_eq!(killed.status.code(), None, "a signal ended it");
        assert_eq!(after(&place, "drop "), Vec::<String>::new());
        place
    }

    /// Whether the test that killed its run still runs.
    fn goes_on(place: &Place) -> bool {
        let pid = fs::read_to_string(place.path("marks.pid")).expect("its process");
        let look = Command::new("kill").args(["-0", pid.trim()]).output();
        look.expect("kill starts").status.success()
    }

    #[test]
    fn what_a_killed_run_left_ends_only_after_its_commands() {
        let place = killed_in_its_test();
        collected(&place);
        assert!(!goes_on(&place));
        assert_eq!(after(&place, "test ").len(), 1);
        assert_eq!(after(&place, "make "), after(&place, "drop "));
        assert_eq!(place.marks().last().map(String::as_str), Some("stop"));
        let (code, doc) = place.run(&["api.a"], &[]);
        assert_eq!(code, Some(0), "{doc:#}");
        assert_eq!(after(&place, "start").len(), 2, "one of its own");
        collected(&place);
    }

    /// The file that would name its processes cannot be read. Nothing ends then, and `gc` and the
    /// next run say so.
    #[test]
    fn a_killed_run_whose_end_cannot_be_told_is_named_and_loses_nothing() {
        let place = killed_in_its_test();
        let find = Command::new("find")
            .arg(place.path("queue"))
            .args(["-path", "*/launch/*.ack"])
            .output();
        let found = String::from_utf8(find.expect("find starts").stdout).expect("paths");
        let noted = |ack: &str| PathBuf::from(ack).with_extension("members");
        let notes: Vec<_> = found.lines().map(noted).collect();
        assert!(!notes.is_empty());
        for note in &notes {
            fs::create_dir_all(note).expect("its folder");
            fs::write(note.join("members.json"), "torn").expect("damaged");
        }
        let (code, doc) = place.json(&["resources", "gc"], &[]);
        assert_eq!(code, Some(3), "{doc:#}");
        assert!(doc.to_string().contains("is not known"), "{doc:#}");
        let (code, doc) = place.run(&["api.a"], &[]);
        assert_eq!(code, Some(3), "{doc:#}");
        assert!(doc.to_string().contains("members.json"), "{doc:#}");
        assert!(goes_on(&place));
        assert_eq!(after(&place, "drop "), Vec::<String>::new());
        for note in notes {
            fs::remove_dir_all(note).expect("removed");
        }
        collected(&place);
        assert!(!goes_on(&place));
        assert_eq!(after(&place, "make "), after(&place, "drop "));
    }

    /// A child started in its own session (`setsid`) before a `kill -9` is named in the
    /// launcher's ledger, so `resources gc` ends it before cleaning up the service.
    #[test]
    fn a_detached_process_of_a_killed_run_is_found_through_its_ledger() {
        let test = "set -eu
echo \"test $COPY\" >> 'MARKS'
python3 -c '
import glob, os, subprocess, sys, time
p = subprocess.Popen([\"sleep\", \"300\"], start_new_session=True)
open(sys.argv[1], \"w\").write(str(p.pid))
notes = os.path.join(os.path.dirname(sys.argv[1]), \"queue\", \"**\", \"launch\", \"*.members\", \"members.json\")
needle = f\"\\\"pid\\\":{p.pid}\"
deadline = time.monotonic() + 15.0
while time.monotonic() < deadline:
    for path in glob.glob(notes, recursive=True):
        try:
            if needle in open(path).read():
                sys.exit(0)
        except OSError:
            pass
    time.sleep(0.05)
sys.exit(\"detached child never appeared in the session ledger\")
' 'MARKS.pid'
above= pid=$PPID
while case $(ps -o comm= -p \"$pid\") in */fastgate) true ;; *) false ;; esac; do
  above=\"$above $pid\" pid=$(ps -o ppid= -p \"$pid\" | tr -d ' ')
done
kill -KILL $above
exec sleep 300
";
        let files = [("test.sh", test), ("cases/one.txt", "one")];
        let place = Place::of(COPIED, EACH_BOUNDARY, &files);
        let killed = place.fastgate(&["run", "api.a"], &[]);
        assert_eq!(killed.status.code(), None, "no signal ended it: {killed:?}");
        assert!(goes_on(&place), "detached sleeper outlived kill -9");
        collected(&place);
        assert!(!goes_on(&place), "gc ended the detached sleeper via ledger");
        assert_eq!(after(&place, "make "), after(&place, "drop "));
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
