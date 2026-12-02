use super::*;
use crate::ordinary::{Lookup, Results, SampleRate};
use fast_gate_config::{Find, LoadOptions, load};
use fast_gate_home::{Home, Located, ProjectId, Source};
use std::{process::Command, time::Duration};

struct Fixture {
    _repo: tempfile::TempDir,
    _home: tempfile::TempDir,
    project: fast_gate_config::Loaded,
    results: Results,
}

impl Fixture {
    fn new(folder: &str, selection: &str, owns: Option<&str>) -> Self {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path().join(folder);
        fs::create_dir_all(&root).unwrap();
        let owns = owns.map_or_else(String::new, |path| format!("owns = [\"{path}\"]"));
        let config = format!(
            r#"
[target.unit]
runner = "command"
command = ["/bin/true"]
owns = ["unit.sh"]

[target.t]
runner = "command"
selection = "{selection}"
cache-inputs = "declared"
command = ["/bin/sh", "test.sh"]
{owns}
"#
        );
        fs::write(root.join("fast-gate.toml"), config).unwrap();
        fs::write(root.join("unit.sh"), "exit 0\n").unwrap();
        fs::write(root.join("test.sh"), "exit 0\n").unwrap();
        fs::write(root.join("owned-by-t.txt"), "stable\n").unwrap();
        fs::write(root.join("Cargo.lock"), "# original\n").unwrap();
        git(repo.path(), &["init", "-q"]);
        git(repo.path(), &["add", "--", "."]);

        let temp_home = tempfile::tempdir().unwrap();
        let home = Home::open(&Located {
            path: temp_home.path().into(),
            source: Source::Default,
        })
        .unwrap();
        let project = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        let results =
            Results::open(&home, &ProjectId::explicit("declared-review").unwrap()).unwrap();
        Self {
            _repo: repo,
            _home: temp_home,
            project,
            results,
        }
    }

    fn collect(&self) -> Vec<InputStamp> {
        self.collect_at(&self.project.root)
    }

    fn collect_at(&self, root: &Path) -> Vec<InputStamp> {
        let project = &self.project;
        collect(
            &Request {
                root,
                cwd: root,
                compiled: &project.compiled,
                targets: BTreeSet::from(["t"]),
                tools: &["/bin/sh".into()],
                configs: std::slice::from_ref(&project.file),
                search: OsStr::new("/usr/bin:/bin"),
            },
            &[],
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap()
    }

    fn edited_input_misses(&self, path: &str, new: &str) {
        self.results
            .remember(
                &self.project.root,
                &self.results.begin("t").unwrap(),
                "declared",
                "previous",
                self.collect(),
            )
            .unwrap();
        assert!(matches!(self.lookup(), Lookup::Hit(_)));
        fs::write(self.project.root.join(path), new).unwrap();
        assert!(
            matches!(self.lookup(), Lookup::Miss(_)),
            "the edit to {path} was reused"
        );
    }

    fn lookup(&self) -> Lookup {
        self.results
            .lookup_declared(
                &self.project.root,
                "t",
                "declared",
                SampleRate::from_basis_points(0).unwrap(),
                &self.collect(),
            )
            .decision()
    }
}

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("/usr/bin/git")
            .args(args)
            .current_dir(root)
            .env_clear()
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn review_regression_a_declared_subproject_rechecks_its_script() {
    Fixture::new("sub", "default", Some("test.sh")).edited_input_misses("test.sh", "exit 1\n");
}

#[test]
fn review_regression_a_declared_subproject_rechecks_its_lockfile() {
    Fixture::new("sub", "default", Some("test.sh"))
        .edited_input_misses("Cargo.lock", "# changed\n");
}

#[test]
fn review_regression_a_declared_opt_in_target_rechecks_an_unowned_script() {
    Fixture::new("", "opt-in", None).edited_input_misses("test.sh", "exit 1\n");
}

#[test]
fn review_regression_a_declared_affected_target_rechecks_an_unowned_script() {
    Fixture::new("", "affected", Some("owned-by-t.txt")).edited_input_misses("test.sh", "exit 1\n");
}

#[test]
fn symlinked_project_roots_still_hash_working_file_bytes() {
    use std::{
        fs::{File, FileTimes},
        os::unix::fs::symlink,
    };

    let fixture = Fixture::new("", "default", Some("test.sh"));
    let aliases = tempfile::tempdir().unwrap();
    let alias = aliases.path().join("checkout");
    symlink(&fixture.project.root, &alias).unwrap();

    let before = fixture.collect_at(&alias);
    let script = alias.join("test.sh");
    let modified = fs::metadata(&script).unwrap().modified().unwrap();
    fs::write(&script, "exit 1\n").unwrap();
    File::open(&script)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();

    assert_ne!(fixture.collect_at(&alias), before);
}

#[test]
fn a_declared_pass_compares_the_consuming_checkout_inventory() {
    let first = Fixture::new("sub", "default", Some("test.sh"));
    let other = Fixture::new("sub", "default", Some("test.sh"));
    first
        .results
        .remember(
            &first.project.root,
            &first.results.begin("t").unwrap(),
            "declared",
            "first",
            first.collect(),
        )
        .unwrap();
    let lookup = || {
        first
            .results
            .lookup_declared(
                &other.project.root,
                "t",
                "declared",
                SampleRate::from_basis_points(0).unwrap(),
                &other.collect(),
            )
            .decision()
    };
    assert!(matches!(lookup(), Lookup::Hit(id) if id == "first"));
    fs::write(other.project.root.join("Cargo.lock"), "# changed\n").unwrap();
    assert!(matches!(lookup(), Lookup::Miss(_)));
}
