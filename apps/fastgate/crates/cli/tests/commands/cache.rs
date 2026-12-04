use crate::common::{Sample, code, stdout};
use fastgate_cache::maintenance;
use fastgate_store::{Area, CacheShare, Home, Located, ProjectId, Source};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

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
            "[cache]\nkeep-days = 1\nmax-pass-bytes = 6\n",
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
fn cache_prune_defaults_to_preview_and_removes_only_eligible_files() {
    let f = Fixture::new();
    f.limits();
    let ordinary = f.ordinary();
    let old_pass = ordinary.join(format!("pass-{}.json", "a".repeat(64)));
    let new_pass = ordinary.join(format!("pass-{}.json", "b".repeat(64)));
    for path in [&old_pass, &new_pass] {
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
    assert!([&old_pass, &old_run].iter().all(|path| path.exists()));
    drop(activity);

    let (applied, out) = f.sample.json(&["cache", "prune", "--apply"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(applied["projects"]["retention"]["runs"], 1);
    assert!([&old_pass, &old_run].iter().all(|path| !path.exists()));
    assert!(
        [&new_pass, &live_run, &disabled]
            .iter()
            .all(|path| path.exists())
    );
}
