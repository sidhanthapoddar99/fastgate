//! `fastgate projects` as a person runs it, and the daily removal of old temporary projects. What a
//! removal takes and leaves is tested in `fastgate-projects`.

use super::analyze::run;
use crate::common::{Sample, code, conforms, stderr, stdout};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;

mod careful;
mod days;
mod graphs;

const DAY: i64 = 24 * 60;
const UNIT: &str = "paths: ['**']\ncustom:\n  unit: { type: test, run: ['true'], reads: [] }\n";

/// A home with two temporary projects, one of them old, and an old one elsewhere.
struct Machine {
    sample: Sample,
}

impl Machine {
    fn new() -> Self {
        let sample = Sample::new();
        configure(&sample, UNIT);
        sample.keep(&[
            run("trial-old", "/tmp/made-up/old", "aaaa00000001", 8 * DAY),
            run("trial-new", "/tmp/made-up/new", "bbbb00000002", 6 * DAY),
            run("shop", "/code/shop", "cccc00000003", 40 * DAY),
        ]);
        Self { sample }
    }

    /// The account's home is not in the system's folder for temporary files, as a test's own is,
    /// because that folder would then hold no temporary project.
    fn ask(&self, words: &[&str]) -> std::process::Output {
        let home = env!("CARGO_TARGET_TMPDIR");
        self.sample.run_env(words, &[("HOME", home)])
    }

    fn json(&self, words: &[&str]) -> Value {
        let out = self.ask(&[words, &["--json"]].concat());
        assert_eq!(code(&out), 0, "{words:?}: {}", stdout(&out));
        let doc = serde_json::from_slice(&out.stdout).expect("a document");
        let path = if words.contains(&"remove") { 2 } else { 1 };
        conforms(&self.sample, &words[..path], &doc);
        doc
    }

    fn listed(&self) -> Value {
        names(&self.json(&["projects"]), "projects")
    }

    /// The folder in this entry of the home that belongs to `project`.
    fn folder(&self, entry: &str, project: &str) -> PathBuf {
        let id = fastgate_store::ProjectId::explicit(project).expect("id");
        let home = self.sample.home.path().join("fastgate");
        home.join(entry).join(id.folder_name())
    }

    /// A folder of `project` with a file in it, as a writer leaves it.
    fn claimed(&self, entry: &str, project: &str) -> PathBuf {
        let folder = self.folder(entry, project);
        std::fs::create_dir_all(&folder).expect("mkdir");
        std::fs::write(folder.join(".project-id"), format!("{project}\n")).expect("claim");
        std::fs::write(folder.join("file"), "x").expect("file");
        folder
    }
}

/// Makes the sample the project `ours` with this boundary `api`.
fn configure(sample: &Sample, boundary: &str) {
    sample.config(&[
        ("fastgate.yaml", "id: ours\n"),
        ("boundaries/api.yaml", boundary),
    ]);
}

#[test]
fn disk_storage_agrees_with_projects_and_keeps_the_largest_first() {
    let m = Machine::new();
    let folder = m.claimed("cache", "shop");
    std::fs::write(folder.join("large"), vec![0; 65536]).unwrap();
    std::fs::hard_link(folder.join("large"), folder.join("another")).unwrap();
    let listed = m.json(&["projects"]);
    let status = m.json(&["status", "--machine", "--disk"]);
    let storage = &status["status"]["analytics"]["builds"]["storage"];
    assert_eq!(storage["state"], "read");
    assert_eq!(storage["total_bytes"], listed["total_bytes"]);
    let largest = &storage["projects"][0];
    assert_eq!(largest["project"], "shop");
    assert_eq!(largest["builds"], listed["projects"][2]["bytes"]["builds"]);
    assert_eq!(largest["next_bytes"], 0);
    assert_eq!(storage["retention"]["history_days"], 90);
    assert_eq!(storage["last_cleanup_ms"], Value::Null);
    #[cfg(target_os = "linux")]
    assert_eq!(largest["command"], "fastgate projects remove shop");
    #[cfg(not(target_os = "linux"))]
    assert_eq!(largest["command"], "fastgate projects");
    assert!(folder.join("large").exists());
}

fn names(doc: &Value, part: &str) -> Value {
    let rows = doc[part].as_array().expect("rows");
    rows.iter().map(|row| row["project"].clone()).collect()
}

#[test]
fn the_list_and_the_preview_change_nothing_and_apply_removes_what_was_shown() {
    let m = Machine::new();
    assert_eq!(m.listed(), json!(["trial-new", "trial-old", "shop"]));
    let list = stdout(&m.ask(&["projects"]));
    assert!(list.contains("temporary, gone"), "{list}");
    assert!(list.contains("3 projects, 3 runs"), "{list}");

    let preview = m.json(&["projects", "remove", "--temporary"]);
    assert_eq!(preview["applied"], false);
    assert_eq!(
        names(&preview, "projects"),
        json!(["trial-new", "trial-old"])
    );
    let text = stdout(&m.ask(&["projects", "remove", "--temporary"]));
    assert!(text.contains("Would remove 2 projects"), "{text}");
    assert!(text.contains("can not be undone"), "{text}");
    assert_eq!(m.listed(), json!(["trial-new", "trial-old", "shop"]));

    let done = m.json(&["projects", "remove", "--temporary", "--apply"]);
    assert_eq!(names(&done, "projects"), names(&preview, "projects"));
    let removed = |row: &Value| row["removed"] == true;
    assert!(
        done["projects"]
            .as_array()
            .expect("rows")
            .iter()
            .all(removed)
    );
    assert_eq!(m.listed(), json!(["shop"]));
    let text = stdout(&m.ask(&["projects", "remove", "--temporary", "--apply"]));
    assert_eq!(text, "Nothing was removed.\n");
}

#[test]
fn a_removal_says_which_projects_it_is_about() {
    let m = Machine::new();
    let chosen = |words: &[&str]| {
        let doc = m.json(&[&["projects", "remove"], words].concat());
        names(&doc, "projects")
    };
    assert_eq!(chosen(&["shop", "trial-old"]), json!(["trial-old", "shop"]));
    assert_eq!(chosen(&["--unused", "7d"]), json!(["trial-old", "shop"]));
    assert_eq!(
        chosen(&["--unused", "7d", "--temporary"]),
        json!(["trial-old"])
    );
    assert_eq!(chosen(&["--gone", "--unused", "30d"]), json!(["shop"]));
    for (words, said) in [
        (&["remove"][..], "required"),
        (&["remove", "shop", "--gone"], "cannot be used with"),
        (
            &["remove", "sho", "--apply"],
            "keeps nothing of a project `sho`",
        ),
        (&["remove", "--unused", "soon"], "no length of time"),
    ] {
        let out = m.ask(&[&["projects"], words].concat());
        assert_eq!(code(&out), 2, "{words:?}");
        assert!(stderr(&out).contains(said), "{words:?}: {}", stderr(&out));
    }
    assert_eq!(m.listed(), json!(["trial-new", "trial-old", "shop"]));
}

#[test]
fn a_project_with_a_live_run_is_refused_by_name_and_stays_with_a_filter() {
    let m = Machine::new();
    let slow = UNIT.replace("['true']", "[sleep, '600']");
    configure(&m.sample, &slow);
    let mut child = m
        .sample
        .command()
        .args(["run", "api.unit"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("a run");
    m.sample.await_admission(&mut child);
    let by_name = m.ask(&["projects", "remove", "ours", "--apply"]);
    // Every project here has a use before tomorrow, so the filter fits all of them.
    let words = ["projects", "remove", "--unused", "0m", "--apply", "--json"];
    let by_filter = m.ask(&words);
    let after = m.listed();
    child.kill().expect("stopped");
    child.wait().expect("ended");

    assert_eq!(code(&by_name), 3, "{}", stdout(&by_name));
    let said = stderr(&by_name);
    assert!(
        said.contains("FG1035") && said.contains("ours is active"),
        "{said}"
    );
    let doc: Value = serde_json::from_slice(&by_filter.stdout).expect("a document");
    assert_eq!(names(&doc, "kept"), json!(["ours"]), "{doc}");
    assert_eq!(
        names(&doc, "projects"),
        json!(["trial-new", "trial-old", "shop"])
    );
    assert_eq!(after, json!(["ours"]));
}

#[test]
fn the_first_run_of_a_day_removes_temporary_projects_a_week_after_their_last_run() {
    let m = Machine::new();
    let gone = tempfile::tempdir().expect("a checkout");
    let lints = m.claimed("cache", "shop").join("lint");
    // The same look takes the builds of a checkout that is gone, in any project.
    let build = |key: &str| {
        let dir = lints.join(format!("checkout-{}", key.repeat(16)));
        std::fs::create_dir_all(&lints).expect("mkdir");
        let checkout = gone.path().join("gone");
        std::fs::create_dir_all(&checkout).expect("mkdir");
        drop(fastgate_base::fs::upkeep::share(&dir, &checkout).expect("a build"));
        std::fs::remove_dir(checkout).expect("rmdir");
        dir
    };
    let first = build("0a");
    let out = m.ask(&["run", "api.unit"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let said = stderr(&out);
    assert!(said.contains("trial-old"), "{said}");
    assert!(said.contains("1 build folder that nobody needs"), "{said}");
    assert!(!first.exists());
    assert_eq!(m.listed(), json!(["ours", "trial-new", "shop"]));

    // The next one of the day does not look again.
    let again = run("trial-again", "/tmp/made-up/again", "dddd00000004", 9 * DAY);
    m.sample.keep(&[again]);
    let second = build("0b");
    assert_eq!(code(&m.ask(&["run", "api.unit"])), 0);
    assert!(second.exists());
    let left = m.listed();
    assert_eq!(left, json!(["ours", "trial-new", "trial-again", "shop"]));
}

#[test]
fn a_removed_project_that_runs_again_starts_as_a_new_one() {
    let m = Machine::new();
    assert_eq!(code(&m.ask(&["run", "api.unit"])), 0);
    let done = m.json(&["projects", "remove", "ours", "--apply"]);
    assert_eq!(done["projects"][0]["removed"], true);
    let out = m.ask(&["run", "api.unit", "--json"]);
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(doc["ok"], true);
    assert!(
        doc["targets"][0]["reused"].is_null(),
        "its pass is gone: {doc}"
    );
    let list = m.json(&["projects"]);
    assert_eq!(list["projects"][0]["project"], "ours");
    assert_eq!(list["projects"][0]["runs"], 1);
}
