use crate::common::{Sample, code, stdout};
use fastgate_base::fs::upkeep;
use fastgate_store::{Area, CacheShare, Home, Located, ProjectId, Source};
use serde_json::json;
use std::collections::BTreeSet;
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
        Self::of(Sample::with_config(&[
            ("fastgate.yaml", "id: retention\n"),
            (
                "boundaries/api.yaml",
                "paths: ['**']\ncustom:\n  words: { type: test, run: ['true'], reads: [] }\n",
            ),
        ]))
    }

    /// The project in the form that takes a limit of its own.
    fn old() -> Self {
        let sample = Sample::new();
        let root = sample.dir.path();
        let _ = fs::remove_dir_all(root.join(".fastgate"));
        let _ = fs::remove_file(sample.home.path().join("fastgate/fastgate.yaml"));
        crate::common::write_project(
            root.join("fastgate.toml"),
            "[project]\nid = \"retention\"\n[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
        )
        .unwrap();
        Self::of(sample)
    }

    fn of(sample: Sample) -> Self {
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

    /// Lets the home keep this many bytes of passes for each project.
    fn limit(&self, bytes: u64) {
        let text = format!("reserve:\n  disk-floor: 0KiB\nretention:\n  max-pass-bytes: {bytes}\n");
        fs::write(self.home.root().join("fastgate.yaml"), text).unwrap();
    }

    fn old_limit(&self, bytes: u64) {
        let text = format!("[retention]\nmax-pass-bytes = {bytes}\n");
        fs::write(self.home.root().join("fastgate.toml"), text).unwrap();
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
fn a_run_prunes_only_its_projects_passes_to_nine_tenths_of_the_limit() {
    let f = Fixture::new();
    let dir = f.ordinary();
    let entry = |c: &str| dir.join(format!("pass-{}.json", c.repeat(64)));
    let files = [entry("a"), entry("b"), entry("c")];
    let now = SystemTime::now();
    for ((path, bytes), age) in files.iter().zip([10, 45, 50]).zip([30, 20, 10]) {
        fs::write(path, vec![0; bytes]).unwrap();
        File::open(path)
            .unwrap()
            .set_modified(now - Duration::from_secs(age))
            .unwrap();
    }
    let trace = dir.join(format!("stat-{}.json", "e".repeat(64)));
    fs::write(&trace, b"history").unwrap();
    let other = ProjectId::explicit("other").unwrap();
    let folder = f
        .home
        .cache_dir(CacheShare::Results, &other)
        .unwrap()
        .0
        .join("ordinary-v2");
    fs::create_dir_all(&folder).unwrap();
    let theirs = folder.join(files[0].file_name().unwrap());
    fs::write(&theirs, [0; 200]).unwrap();

    let run = |limit| {
        f.limit(limit);
        let out = f.sample.run(&["run", "--no-cache"]);
        assert_eq!(code(&out), 0, "{out:?}");
    };
    run(105);
    assert!(files.iter().all(|path| path.exists()));
    run(100);
    assert_eq!(
        files.each_ref().map(|path| path.exists()),
        [false, false, true]
    );
    run(0);
    assert!(!files[2].exists());
    assert!(trace.exists() && theirs.exists());
}

#[test]
fn zero_room_prunes_the_pass_just_published_after_reporting_its_result() {
    let f = Fixture::new();
    f.limit(0);
    crate::common::commit(f.sample.dir.path(), "test project");
    for _ in 0..2 {
        let (doc, out) = f.sample.json(&["run", "--cache"]);
        assert_eq!(code(&out), 0, "{doc}");
        let cache = &doc["targets"][0]["cache"];
        assert_eq!(cache["state"], "fresh", "{doc}");
        assert!(
            cache["why"].as_str().unwrap().contains("was stored"),
            "{cache}"
        );
        assert!(!fs::read_dir(f.ordinary()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("pass-")
        }));
    }
}

#[test]
fn cache_prune_defaults_to_preview_and_removes_only_eligible_files() {
    let f = Fixture::new();
    f.limit(6);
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
    let (preview, out) = f.sample.json(&["cache", "prune"]);
    assert_eq!(code(&out), 0);
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["projects"]["retention"]["passes"], 1);
    assert!(old_pass.exists());

    let (applied, out) = f.sample.json(&["cache", "prune", "--apply"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(applied["projects"]["retention"]["passes"], 1);
    assert!(!old_pass.exists());
    assert!(
        [&new_pass, &old_run, &disabled]
            .iter()
            .all(|path| path.exists())
    );
    let (status, _) = f.sample.json(&["cache", "status"]);
    let kept = std::fs::metadata(f.dir(Area::Runs).join(fastgate_store::PROJECT_ID_FILE))
        .map_or(0, |m| m.len());
    assert_eq!(status["projects"][0]["run_bytes"], 4 + kept);
}

#[test]
fn home_prune_uses_the_last_run_override_and_forgets_it_when_removed() {
    let f = Fixture::old();
    f.old_limit(6);
    let ordinary = f.ordinary();
    let pass = ordinary.join(format!("pass-{}.json", "c".repeat(64)));
    fs::write(&pass, b"1234567").unwrap();
    let path = f.sample.dir.path().join("fastgate.toml");
    let base = crate::common::project_text(&path).unwrap();
    let run = || {
        let out = f.sample.run(&["run", "--no-cache"]);
        assert_eq!(code(&out), 0, "{out:?}");
    };
    let preview = || {
        // Simulate a new receipt arriving between the last run and a manual prune.
        fs::write(&pass, b"1234567").unwrap();
        let out = f
            .sample
            .run_in(f.sample.home.path(), &["cache", "prune", "--json"], &[]);
        assert_eq!(code(&out), 0, "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        doc["projects"]["retention"]["passes"].as_u64().unwrap()
    };

    let limited = format!("{base}\n[retention]\nmax-pass-bytes = 7\n");
    crate::common::write_test_project(&path, limited).unwrap();
    run();
    assert_eq!(preview(), 0);
    f.sample
        .write("fastgate.local.toml", "[retention]\nmax-pass-bytes = 0\n");
    run();
    assert_eq!(preview(), 1);
    fs::remove_file(f.sample.dir.path().join("fastgate.local.toml")).unwrap();
    crate::common::write_test_project(&path, base).unwrap();
    run();
    assert_eq!(preview(), 1);
    f.old_limit(7);
    assert_eq!(preview(), 0);
    assert!(pass.exists());
}

#[test]
fn applying_the_local_limit_only_removes_passes_of_that_project() {
    let f = Fixture::old();
    let file = format!("pass-{}.json", "d".repeat(64));
    let ours = f.ordinary().join(&file);
    let other = ProjectId::explicit("other").unwrap();
    let other_dir = f
        .home
        .cache_dir(CacheShare::Results, &other)
        .unwrap()
        .0
        .join("ordinary-v2");
    fs::create_dir_all(&other_dir).unwrap();
    let theirs = other_dir.join(&file);
    for path in [&ours, &theirs] {
        fs::write(path, b"123").unwrap();
    }
    f.sample
        .write("fastgate.local.toml", "[retention]\nmax-pass-bytes = 0\n");
    let (doc, out) = f.sample.json(&["config", "show"]);
    assert_eq!(code(&out), 0, "{out:?}");
    let row = doc["values"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["key"] == "retention.max-pass-bytes")
        .unwrap();
    assert_eq!(row["source"]["file"], "fastgate.local.toml");
    assert_eq!(row["value"], 0);
    let out = f.sample.run(&["run", "--no-cache"]);
    assert_eq!(code(&out), 0, "{out:?}");
    fs::write(&ours, b"new").unwrap();
    let out = f
        .sample
        .run_in(f.sample.home.path(), &["cache", "prune", "--apply"], &[]);
    assert_eq!(code(&out), 0, "{out:?}");
    assert!(!ours.exists());
    assert!(theirs.exists());
}

#[test]
fn a_cmake_build_is_shown_and_goes_with_its_checkout_but_never_under_a_run() {
    let f = Fixture::new();
    let all = f.home.cache_dir(CacheShare::Cmake, &f.project).unwrap().0;
    let here = f.sample.dir.path();
    // Each is named as fastgate names them.
    let [gone, held, old, used] = ["a", "b", "c", "d"].map(|digit| digit.repeat(24));
    let [one, two] = ["one", "two"].map(|name| f.sample.home.path().join(name));
    let build = |id: &str, checkout: &Path| {
        fs::create_dir_all(all.join(id).join("build")).unwrap();
        fs::write(all.join(id).join("build/object"), "12345").unwrap();
        fs::create_dir_all(checkout).unwrap();
        upkeep::share(&all.join(id), checkout).unwrap()
    };
    drop(build(&used, here));
    drop(build(&gone, &one));
    let long_ago = SystemTime::now() - Duration::from_secs(32 * 86_400);
    build(&old, here).file().set_modified(long_ago).unwrap();
    drop(build(&held, &two));
    let _held = upkeep::locked(&all.join(&held)).unwrap().unwrap();
    fs::remove_dir(&one).unwrap();
    fs::remove_dir(&two).unwrap();

    let ids = |builds: &serde_json::Value| {
        let builds = builds.as_array().unwrap().iter();
        let ids = builds.map(|row| row["id"].as_str().unwrap().to_owned());
        ids.collect::<BTreeSet<_>>()
    };
    let named = |ids: &[&String]| ids.iter().map(|id| (*id).clone()).collect();
    let (status, _) = f.sample.json(&["cache", "status"]);
    crate::common::conforms(&f.sample, &["cache", "status"], &status);
    let builds = &status["projects"][0]["cmake_builds"];
    let every: BTreeSet<_> = named(&[&gone, &held, &old, &used]);
    assert_eq!(ids(builds), every);
    let builds = builds.as_array().unwrap();
    let held_row = builds.iter().find(|row| row["id"] == *held).unwrap();
    assert_eq!(held_row["busy"], true);
    assert_eq!(held_row["checkout"], two.to_str().unwrap());
    let note = fs::read(all.join(&held).join("checkout")).unwrap();
    assert_eq!(held_row["bytes"], 5 + note.len());
    // The clock can be wrong today, so a folder is not old before a look on another day says so too.
    let cache = f.home.path(Area::Cache);
    let first = json!({"used": fastgate_base::time::unix_ms(long_ago), "old_since": 1});
    let name = all.join(&old).strip_prefix(&cache).unwrap().to_owned();
    let look = json!({"at": 1, "checkouts": [], "folders": {name.to_str().unwrap(): first}});
    let (early, _) = f.sample.json(&["cache", "prune"]);
    assert_eq!(
        ids(&early["projects"]["retention"]["cmake_builds"]),
        named(&[&gone])
    );
    let cleanup = f.home.path(Area::Cleanup).join("last-look.json");
    fs::write(cleanup, look.to_string()).unwrap();
    for words in [&["cache", "prune"][..], &["cache", "prune", "--apply"]] {
        assert!(all.join(&gone).exists() && all.join(&old).exists());
        let (pruned, out) = f.sample.json(words);
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        crate::common::conforms(&f.sample, &["cache", "prune"], &pruned);
        let project = &pruned["projects"]["retention"];
        assert_eq!(ids(&project["cmake_builds"]), named(&[&gone, &old]));
        assert_eq!(project["busy"], true);
    }
    let left = [&gone, &held, &old, &used].map(|id| all.join(id).join("build/object").exists());
    assert_eq!(left, [false, true, false, true]);
}
