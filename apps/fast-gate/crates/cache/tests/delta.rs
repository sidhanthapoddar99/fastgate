use fast_gate_cache::{
    Cache, Candidate, Context, Input, InputKind, Lookup, Observation, Presence, Recording,
    Snapshot, VerifiedRun, declared_paths,
};
use fast_gate_config::{Find, LoadOptions, Loaded, load};
use fast_gate_git::Repo;
use fast_gate_home::{Home, Located, ProjectId, Source};
use fast_gate_select::Changes;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

struct Branch {
    scratch: tempfile::TempDir,
    home: Home,
    repo: Repo,
    config: Loaded,
    project: ProjectId,
}

impl Branch {
    fn new() -> Self {
        let scratch = tempfile::tempdir().expect("fixture");
        let root = scratch.path().join("project");
        std::fs::create_dir(&root).expect("root");
        git(&root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("fast-gate.toml"), CONFIG).expect("config");
        let home = Home::open(&Located {
            source: Source::Variable,
            path: scratch.path().join("home"),
        })
        .expect("home");
        let project = ProjectId::explicit("delta").expect("ID");
        let repo = Repo::open(&root).expect("git root");
        let config = load(&LoadOptions::files_only(Find::Upward(root))).expect("read config");
        Self {
            scratch,
            home,
            repo,
            config,
            project,
        }
    }

    fn root(&self) -> PathBuf {
        self.scratch.path().join("project")
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.root().join(name), content).expect("input");
    }

    fn commit(&self, name: &str) {
        git(&self.root(), &["add", "--all"]);
        git(&self.root(), &["commit", "-q", "-m", name]);
    }

    fn passed(&self, unit: &str, label: &str) {
        let cache = Cache::open(&self.home, &self.project).expect("results store");
        let inputs = self
            .inputs(unit)
            .into_iter()
            .map(|input| Observation {
                input,
                presence: Presence::Present,
            })
            .collect();
        let run = VerifiedRun {
            run_id: label.into(),
            unit: unit.into(),
            lane: "ordinary".into(),
            recording: Recording::Complete {
                run_id: label.into(),
                unit: unit.into(),
                lane: "ordinary".into(),
                inputs,
            },
        };
        let candidate = Candidate::stage(self.snapshot(unit), self.snapshot(unit), &run)
            .expect("verified pass");
        cache.publish(candidate, now()).expect("published");
    }

    fn passes(&self, base: &str) -> BTreeMap<String, Option<String>> {
        let changes = self.repo.changed(base, |_| false).expect("delta");
        let plan = fast_gate_select::select(
            &self.config.compiled,
            &Changes {
                paths: changes.paths,
                outside: changes.outside,
            },
        )
        .expect("plan");
        let cache = Cache::open(&self.home, &self.project).expect("results store");
        plan.run_names()
            .map(|unit| {
                let pass = match cache.find(self.snapshot(unit).key(), now()) {
                    Lookup::Hit(pass) => Some(pass.run_id),
                    Lookup::Miss(_) => None,
                };
                (unit.to_owned(), pass)
            })
            .collect()
    }

    fn inputs(&self, unit: &str) -> BTreeSet<Input> {
        declared_paths(
            &self.root(),
            &self.config.compiled,
            &BTreeSet::from([unit]),
            std::iter::empty(),
        )
        .expect("input paths")
        .into_iter()
        .map(|path| Input {
            kind: InputKind::Content,
            path,
        })
        .collect()
    }

    fn snapshot(&self, unit: &str) -> Snapshot {
        let tools = BTreeMap::new();
        let env = BTreeMap::<OsString, OsString>::new();
        let context = Context {
            unit,
            lane: "ordinary",
            config: CONFIG.as_bytes(),
            fast_gate_binary: [1; 32],
            toolchain: &tools,
            derived: &tools,
            environment: &env,
        };
        Snapshot::take(
            &self.root(),
            &context,
            &self.inputs(unit),
            &self.home.case_keys().expect("key"),
            now(),
        )
        .expect("snapshot")
    }
}

fn git(root: &Path, args: &[&str]) {
    let result = Command::new("git")
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").expect("path"))
        .env("HOME", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .expect("git");
    assert!(result.status.success(), "git failed: {:?}", result.stderr);
}

fn now() -> SystemTime {
    SystemTime::now() + Duration::from_secs(10)
}

#[test]
fn delta_reuses_the_last_matching_pass_through_failure_merge_edit_and_revert() {
    let b = Branch::new();
    b.write("api", "A");
    b.write("ui", "A");
    b.write("ordinary", "A");
    b.commit("A");
    let root = b.root();
    git(&root, &["switch", "-q", "-c", "worker"]);
    b.write("api", "B");
    b.commit("B");
    b.passed("api", "pass-b");

    b.write("api", "C");
    b.commit("C fails");
    assert_eq!(b.passes("main")["api"], None);

    b.write("api", "D");
    b.commit("D");
    b.passed("api", "pass-d");

    b.write("ui", "E");
    b.commit("E");
    assert_eq!(b.passes("main")["api"].as_deref(), Some("pass-d"));
    assert_eq!(b.passes("main")["ui"], None);

    git(&root, &["switch", "-q", "main"]);
    b.write("ordinary", "new main");
    b.commit("main advances");
    git(&root, &["switch", "-q", "worker"]);
    git(&root, &["merge", "-q", "--no-edit", "main"]);
    assert_eq!(b.passes("main")["api"].as_deref(), Some("pass-d"));
    assert_eq!(b.passes("main")["ui"], None);

    b.write("api", "uncommitted");
    assert_eq!(b.passes("main")["api"], None);
    b.write("api", "B");
    assert_eq!(b.passes("main")["api"].as_deref(), Some("pass-b"));
}

const CONFIG: &str = r#"
[[rule]]
paths = ["ordinary"]
ignore = true

[target.api]
runner = "command"
command = ["true"]
owns = ["api"]

[target.ui]
runner = "command"
command = ["true"]
owns = ["ui"]
"#;
