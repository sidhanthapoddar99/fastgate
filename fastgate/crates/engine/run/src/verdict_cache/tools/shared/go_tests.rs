use super::super::SharedMetadata;
use crate::language::{Settles, ToolQuery};
use fastgate_store::Home;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

fn make_executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    let running = fs::metadata(std::env::current_exe().unwrap()).unwrap();
    fs::set_permissions(path, running.permissions()).unwrap();
}

fn effective(env: &BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
    env.iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

struct GoFixture {
    dir: tempfile::TempDir,
    root: PathBuf,
    pkg_dir: PathBuf,
    empty_dir: PathBuf,
    vendor_pkg: PathBuf,
    env: BTreeMap<String, String>,
    query: ToolQuery,
    version_query: ToolQuery,
    env_query: ToolQuery,
    answer: String,
    go_version: String,
    go_env_json: String,
}

impl GoFixture {
    fn new(with_vendor: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let pkg_dir = root.join("pkg");
        let empty_dir = root.join("empty");
        let vendor_pkg = root.join("vendor/example.test/dep");
        let bin = dir.path().join("bin");
        let modcache = dir.path().join("modcache");
        for path in [&pkg_dir, &empty_dir, &bin, &modcache] {
            fs::create_dir_all(path).unwrap();
        }
        make_executable(&bin.join("go"), "#!/bin/sh\nexit 0\n");
        let gomod = root.join("go.mod");
        fs::write(&gomod, "module example.test/app\ngo 1.24\n").unwrap();
        fs::write(pkg_dir.join("a.go"), "package pkg\n").unwrap();
        fs::write(
            pkg_dir.join("ignored.go"),
            "//go:build ignore\n\npackage pkg\n",
        )
        .unwrap();
        fs::write(
            empty_dir.join("ignored_other.go"),
            "//go:build ignore\n\npackage empty\n",
        )
        .unwrap();
        let mut pkgs = vec![serde_json::json!({
            "ImportPath": "example.test/app/pkg",
            "Name": "pkg",
            "Dir": pkg_dir,
            "Module": { "Main": true, "Dir": root, "GoMod": gomod },
            "GoFiles": ["a.go"],
        })];
        if with_vendor {
            fs::create_dir_all(&vendor_pkg).unwrap();
            fs::write(
                root.join("vendor/modules.txt"),
                "# example.test/dep v1.0.0\n",
            )
            .unwrap();
            fs::write(vendor_pkg.join("dep.go"), "package dep\n").unwrap();
            pkgs.push(serde_json::json!({
                "ImportPath": "example.test/dep",
                "Name": "dep",
                "Dir": vendor_pkg,
                "Module": { "Path": "example.test/dep", "Version": "v1.0.0" },
                "GoFiles": ["dep.go"],
            }));
        }
        let answer = pkgs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let env = BTreeMap::from([
            ("PATH".to_owned(), bin.to_string_lossy().into_owned()),
            ("SECRET".to_owned(), "do-not-leak".to_owned()),
        ]);
        let query = ToolQuery::new(
            "go",
            [
                "list",
                "-deps",
                "-test",
                "-json=ImportPath,Dir,Module",
                "./...",
            ],
            &root,
        );
        let version_query = ToolQuery::new("go", ["version"], &root);
        let env_query = ToolQuery::new("go", ["env", "-json"], &root);
        let go_env_json = serde_json::json!({
            "GOMOD": gomod,
            "GOWORK": "",
            "GOMODCACHE": modcache,
            "GOFLAGS": "",
            "GOOS": "linux",
        })
        .to_string();
        Self {
            dir,
            root,
            pkg_dir,
            empty_dir,
            vendor_pkg,
            env,
            query,
            version_query,
            env_query,
            answer,
            go_version: "go version go1.27.4 linux/amd64\n".to_owned(),
            go_env_json,
        }
    }

    fn settlers(&self) -> Vec<Settles> {
        vec![
            Settles {
                query: self.version_query.clone(),
                counted: str::to_owned,
                rests_on: |_| Some(Vec::new()),
            },
            Settles {
                query: self.env_query.clone(),
                counted: str::to_owned,
                rests_on: |_| Some(Vec::new()),
            },
        ]
    }

    fn ask_settler(&self) -> impl Fn(&ToolQuery) -> Option<String> + '_ {
        |q| {
            if *q == self.version_query {
                Some(self.go_version.clone())
            } else if *q == self.env_query {
                Some(self.go_env_json.clone())
            } else {
                None
            }
        }
    }

    fn record(&self, keys: &fastgate_store::CaseKeys) -> SharedMetadata {
        let mut shared = SharedMetadata::default();
        let entry = SharedMetadata::prepare(
            keys,
            &self.query,
            (&effective(&self.env), &self.env),
            &self.settlers(),
            &self.ask_settler(),
            &self.answer,
        )
        .expect("go list entry prepares cleanly");
        shared.insert(entry);
        let json = serde_json::to_string(&shared).unwrap();
        assert!(!json.contains("do-not-leak"), "{json}");
        serde_json::from_str(&json).unwrap()
    }

    fn lookup(&self, shared: &SharedMetadata, keys: &fastgate_store::CaseKeys) -> Option<String> {
        shared.lookup(
            keys,
            &self.query,
            (&effective(&self.env), &self.env),
            &self.settlers(),
            &self.ask_settler(),
        )
    }
}

#[test]
fn shared_go_list_refuses_after_source_ignored_or_new_package_edit() {
    let f = GoFixture::new(false);
    let keys = Home::fixture(f.dir.path().join("home"))
        .case_keys()
        .unwrap();
    let other_keys = Home::fixture(f.dir.path().join("other"))
        .case_keys()
        .unwrap();
    let shared = f.record(&keys);

    assert_eq!(f.lookup(&shared, &keys).as_deref(), Some(f.answer.as_str()));
    assert_eq!(f.lookup(&shared, &other_keys), None);

    // 1. Editing an existing Go file in place invalidates.
    fs::write(f.pkg_dir.join("a.go"), "package pkg\n// edited\n").unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
    let shared = f.record(&keys);
    assert!(f.lookup(&shared, &keys).is_some());

    // 2. Editing a Git-ignored Go file in place inside a package dir invalidates.
    fs::write(
        f.pkg_dir.join("ignored.go"),
        "package pkg\nfunc Added() {}\n",
    )
    .unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
    let shared = f.record(&keys);
    assert!(f.lookup(&shared, &keys).is_some());

    // 3. Editing a Git-ignored Go file in place inside a non-package dir under ./... invalidates.
    fs::write(
        f.empty_dir.join("ignored_other.go"),
        "package empty\nfunc NowBuilt() {}\n",
    )
    .unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
    let shared = f.record(&keys);
    assert!(f.lookup(&shared, &keys).is_some());

    // 4. Adding a new package subfolder under ./... invalidates even in the same tick.
    fs::create_dir(f.root.join("newpkg")).unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
}

#[test]
fn shared_go_list_refuses_after_module_sum_or_vendor_creation() {
    let f = GoFixture::new(false);
    let keys = Home::fixture(f.dir.path().join("home"))
        .case_keys()
        .unwrap();
    let shared = f.record(&keys);
    assert!(f.lookup(&shared, &keys).is_some());

    // Editing go.mod invalidates.
    fs::write(f.root.join("go.mod"), "module example.test/app\ngo 1.25\n").unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
    let shared = f.record(&keys);
    assert!(f.lookup(&shared, &keys).is_some());

    // Creating go.sum invalidates.
    fs::write(f.root.join("go.sum"), "example.test/x v1.0.0 h1:abc=\n").unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
    let shared = f.record(&keys);
    assert!(f.lookup(&shared, &keys).is_some());

    // Creating vendor/modules.txt invalidates.
    fs::create_dir(f.root.join("vendor")).unwrap();
    fs::write(f.root.join("vendor/modules.txt"), "# dep\n").unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
}

#[test]
fn shared_go_list_refuses_after_vendored_file_or_settler_change() {
    let mut f = GoFixture::new(true);
    let keys = Home::fixture(f.dir.path().join("home"))
        .case_keys()
        .unwrap();
    let shared = f.record(&keys);
    assert_eq!(f.lookup(&shared, &keys).as_deref(), Some(f.answer.as_str()));

    // Editing a vendored Go source file in place invalidates.
    fs::write(f.vendor_pkg.join("dep.go"), "package dep\n// patched\n").unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
    let shared = f.record(&keys);
    assert!(f.lookup(&shared, &keys).is_some());

    // Editing vendor/modules.txt invalidates.
    fs::write(
        f.root.join("vendor/modules.txt"),
        "# example.test/dep v1.0.1\n",
    )
    .unwrap();
    assert_eq!(f.lookup(&shared, &keys), None);
    let shared = f.record(&keys);
    assert!(f.lookup(&shared, &keys).is_some());

    // Changing go version invalidates.
    let old_version = std::mem::replace(
        &mut f.go_version,
        "go version go1.28.0 linux/amd64\n".into(),
    );
    assert_eq!(f.lookup(&shared, &keys), None);
    f.go_version = old_version;
    assert!(f.lookup(&shared, &keys).is_some());

    // Changing go env (e.g. GOFLAGS) invalidates.
    f.go_env_json = f
        .go_env_json
        .replace(r#""GOFLAGS":"""#, r#""GOFLAGS":"-tags=foo""#);
    assert_eq!(f.lookup(&shared, &keys), None);
}

#[cfg(all(test, unix))]
mod recording {
    use super::*;

    #[test]
    fn coordinator_go_list_is_shared_before_run_and_never_carried_into_after_phase() {
        use crate::verdict_cache::tools::Answers;
        use fastgate_cache::files::Files;
        use fastgate_workspace::git::Repo;
        use std::process::Command;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let f = GoFixture::new(false);
        let home = f.dir.path().join("home");
        let real_path = std::env::var("PATH").unwrap_or_default();
        for args in [&["init", "-q"][..], &["add", "--", "."][..]] {
            let ok = Command::new("git")
                .args(args)
                .current_dir(&f.root)
                .env_clear()
                .env("PATH", &real_path)
                .status()
                .unwrap()
                .success();
            assert!(ok, "{args:?}");
        }
        let version_file = f.dir.path().join("version.txt");
        let env_file = f.dir.path().join("env.txt");
        let list_file = f.dir.path().join("list.txt");
        let list_log = f.dir.path().join("list.calls");
        fs::write(&version_file, &f.go_version).unwrap();
        fs::write(&env_file, &f.go_env_json).unwrap();
        fs::write(&list_file, &f.answer).unwrap();
        let script = format!(
            "#!/bin/sh\ncase \"$1\" in\nversion) cat '{}' ;;\nenv) cat '{}' ;;\nlist) echo hit >> '{}'; cat '{}' ;;\nesac\n",
            version_file.display(),
            env_file.display(),
            list_log.display(),
            list_file.display(),
        );
        let tmp_script = f.dir.path().join("go-script");
        make_executable(&tmp_script, &script);
        let bin_go = f.dir.path().join("bin/go");
        assert!(
            Command::new("cp")
                .arg(&tmp_script)
                .arg(&bin_go)
                .status()
                .unwrap()
                .success()
        );
        let mut env = f.env.clone();
        env.insert(
            "PATH".into(),
            format!("{}:/usr/bin:/bin", f.dir.path().join("bin").display()),
        );
        let eff = effective(&env);
        let repo = Repo::open(&f.root).unwrap();
        let index = f.dir.path().join("index");
        let files = Arc::new(
            Files::look(
                &repo,
                &index,
                &std::collections::BTreeSet::new(),
                Instant::now() + Duration::from_secs(10),
            )
            .unwrap(),
        );
        let settlers = f.settlers();

        let mut coordinator = Answers::new(Home::fixture(&home).case_keys().unwrap());
        coordinator.record_shared();
        coordinator.look_at(&files);
        assert_eq!(
            coordinator
                .ask_settled(&f.query, (&eff, &env), (&files, &settlers))
                .unwrap(),
            f.answer
        );
        let shared = coordinator.export_shared();
        assert!(!shared.is_empty());
        assert_eq!(fs::read_to_string(&list_log).unwrap().lines().count(), 1);

        // Worker reuses coordinator's go list before commands without spawning go list.
        let mut worker = Answers::new(Home::fixture(&home).case_keys().unwrap());
        worker.install_shared(shared);
        worker.look_at(&files);
        assert_eq!(
            worker
                .ask_settled(&f.query, (&eff, &env), (&files, &settlers))
                .unwrap(),
            f.answer
        );
        assert_eq!(
            fs::read_to_string(&list_log).unwrap().lines().count(),
            1,
            "worker must reuse coordinator go list before its run"
        );

        // After commands, coordinator's shared answer is never carried into the after-run ask.
        worker.next_phase();
        worker.look_at(&files);
        assert_eq!(
            worker
                .ask_settled(&f.query, (&eff, &env), (&files, &settlers))
                .unwrap(),
            f.answer
        );
        assert_eq!(
            fs::read_to_string(&list_log).unwrap().lines().count(),
            2,
            "after-run check must ask go list fresh when pre-run came from coordinator"
        );
    }
}
