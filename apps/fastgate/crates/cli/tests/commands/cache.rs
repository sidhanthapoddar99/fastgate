use crate::common::{LIGHT_JOBS, Sample, code, git, stdout};
use fastgate_cache::{maintenance, ordinary::Results};
use fastgate_home::{Area, CacheShare, Home, Located, ProjectId, Source};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

mod tree;

struct Fixture {
    sample: Sample,
    home: Home,
    project: ProjectId,
}

impl Fixture {
    fn new() -> Self {
        let sample = Sample::new();
        fs::write(
            sample.dir.path().join("fastgate.toml"),
            "[project]\nid = \"retention\"\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
        )
        .unwrap();
        let home = Home::open(&Located {
            path: sample.home.path().join("fastgate"),
            source: Source::Variable,
        })
        .unwrap();
        let project = ProjectId::explicit("retention").unwrap();
        Self {
            sample,
            home,
            project,
        }
    }

    fn dir(&self, area: Area) -> PathBuf {
        self.home.project_dir(area, &self.project).unwrap().0
    }

    fn ordinary(&self) -> PathBuf {
        let root = self
            .home
            .cache_dir(CacheShare::Results, &self.project)
            .unwrap()
            .0;
        let ordinary = root.join("ordinary-v2");
        fs::create_dir_all(&ordinary).unwrap();
        ordinary
    }

    fn limits(&self) {
        fs::write(
            self.home.root().join("fastgate.toml"),
            "[cache]\nkeep-days = 1\nmax-pass-bytes = 6\nmax-trace-bytes = 0\n",
        )
        .unwrap();
    }

    fn old_run(&self, name: &str) -> PathBuf {
        let path = self.dir(Area::Runs).join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("run.log"), "logs").unwrap();
        make_old(&path);
        path
    }
}

fn make_old(path: &Path) {
    File::open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400))
        .unwrap();
}

#[test]
fn cache_status_and_enable_report_only_the_cleared_marker() {
    let f = Fixture::new();
    let results = Results::open(&f.home, &f.project).unwrap();
    let attempt = results.begin("pytest").unwrap();
    results
        .disable(&attempt, "sampled rerun disagreed with first-run")
        .unwrap();
    let marker = f.dir(Area::Cache).join("warm-pytest-disabled");
    fs::write(&marker, "").unwrap(); // Legacy warm disables were empty.
    let status = f.sample.run(&["cache", "status"]);
    let text = stdout(&status);
    assert!(
        text.contains("target:pytest") && text.contains("tool:pytest"),
        "{text}"
    );
    let (status, out) = f.sample.json(&["cache", "status"]);
    assert_eq!(code(&out), 0);
    let disabled = &status["projects"][0]["disabled"];
    assert_eq!(
        disabled[0]["reason"],
        "sampled rerun disagreed with first-run"
    );
    assert!(disabled[0]["disabled_at_unix_ms"].as_i64().unwrap() > 0);
    assert_eq!(
        disabled[1]["reason"],
        "warm result disagreed with the cold result"
    );

    let ambiguous = f.sample.run(&["cache", "enable", "pytest"]);
    assert_eq!(code(&ambiguous), 2);
    let (enable, out) = f.sample.json(&["cache", "enable", "target:pytest"]);
    assert_eq!(code(&out), 0);
    assert_eq!(enable["enable"]["disabled"]["selector"], "target:pytest");
    assert!(marker.exists());
    let (status, _) = f
        .sample
        .json(&["cache", "status", "--project", "retention"]);
    assert_eq!(
        status["projects"][0]["disabled"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn cache_prune_defaults_to_preview_and_removes_only_eligible_files() {
    let f = Fixture::new();
    f.limits();
    let ordinary = f.ordinary();
    let old_pass = ordinary.join(format!("pass-{}.json", "a".repeat(64)));
    let new_pass = ordinary.join(format!("pass-{}.json", "b".repeat(64)));
    let trace = ordinary.join(format!("trace-history-{}.json", "c".repeat(64)));
    for path in [&old_pass, &new_pass, &trace] {
        fs::write(path, b"123456").unwrap();
    }
    make_old(&old_pass);
    let disabled = ordinary.join(format!("disabled-{}", "d".repeat(64)));
    fs::write(&disabled, "sampled verdict disagreed\n").unwrap();
    let old_run = f.old_run("123-2147483647");
    let live_run = f.old_run(&format!("123-{}", std::process::id()));
    let activity = maintenance::RunActivity::start(&f.home, &f.project).unwrap();
    let (preview, out) = f.sample.json(&["cache", "prune"]);
    assert_eq!(code(&out), 0);
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["projects"]["retention"]["passes"], 1);
    assert_eq!(preview["projects"]["retention"]["runs"], 0);
    assert_eq!(preview["projects"]["retention"]["busy"], true);
    assert!(
        [&old_pass, &old_run, &trace]
            .iter()
            .all(|path| path.exists())
    );
    drop(activity);

    let (applied, out) = f.sample.json(&["cache", "prune", "--apply"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(applied["projects"]["retention"]["runs"], 1);
    assert!(
        [&old_pass, &old_run, &trace]
            .iter()
            .all(|path| !path.exists())
    );
    assert!(
        [&new_pass, &live_run, &disabled]
            .iter()
            .all(|path| path.exists())
    );
}

#[test]
fn finishing_run_applies_retention_once_during_the_cooldown() {
    let f = Fixture::new();
    f.limits();
    let old = f.ordinary().join(format!("trace-gap-{}", "a".repeat(64)));
    fs::write(&old, b"incomplete").unwrap();
    let out = f.sample.run_env(&["run", "t", "--json"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(!old.exists());
    fs::write(&old, b"incomplete").unwrap();
    let out = f.sample.run_env(&["run", "t", "--json"], &[LIGHT_JOBS]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(old.exists());
}

#[test]
fn an_ignored_selection_does_not_prune() {
    let f = Fixture::new();
    f.limits();
    let config = f.sample.dir.path().join("fastgate.toml");
    let rules = "\n[[rule]]\npaths = [\"**/*.md\"]\nignore = true\n";
    fs::write(&config, fs::read_to_string(&config).unwrap() + rules).unwrap();
    git(f.sample.dir.path(), &["commit", "-qam", "ignore Markdown"]);
    let old = f.ordinary().join(format!("trace-gap-{}", "a".repeat(64)));
    fs::write(&old, b"incomplete").unwrap();
    fs::write(f.sample.dir.path().join("notes.md"), "ignored").unwrap();
    let (report, out) = f.sample.json(&["run", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(report["no_work"], "every_change_ignored");
    assert!(old.exists());
}
