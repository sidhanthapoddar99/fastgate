use super::*;
use crate::ordinary::{Lookup, Results, SampleRate};
use fastgate_store::{Home, Located, ProjectId, Source};
use fastgate_workspace::config::{Find, LoadOptions, load};
use std::{fs, process::Command, time::Duration};

mod exclusions;

struct Fixture {
    _repo: tempfile::TempDir,
    _home: tempfile::TempDir,
    project: fastgate_workspace::config::Loaded,
    results: Results,
}

impl Fixture {
    fn new(folder: &str, selection: &str, owns: Option<&str>) -> Self {
        Self::in_repo(tempfile::tempdir().unwrap(), folder, selection, owns)
    }

    fn in_repo(repo: tempfile::TempDir, folder: &str, selection: &str, owns: Option<&str>) -> Self {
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
        fs::write(root.join("fastgate.toml"), config).unwrap();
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
        collect(&self.request(root, &["/bin/sh".into()]), &[], deadline()).unwrap()
    }

    fn request<'a>(&'a self, root: &'a Path, tools: &'a [String]) -> Request<'a> {
        request_for_project(&self.project, root, tools)
    }

    fn run_inputs(&self) -> Result<Vec<InputStamp>, Unkeyable> {
        self.run_input_snapshot().map(RunInputs::into_stamps)
    }

    fn run_input_snapshot(&self) -> Result<RunInputs, Unkeyable> {
        snapshot_project(&self.project)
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
        self.lookup_inputs(&self.collect())
    }

    fn lookup_inputs(&self, inputs: &[InputStamp]) -> Lookup {
        self.results
            .lookup_declared(
                &self.project.root,
                "t",
                "declared",
                SampleRate::from_basis_points(0).unwrap(),
                inputs,
            )
            .decision()
    }
}

fn request_for_project<'a>(
    project: &'a fastgate_workspace::config::Loaded,
    root: &'a Path,
    tools: &'a [String],
) -> Request<'a> {
    Request {
        root,
        cwd: project.config.runs["t"].cwd.as_deref().unwrap_or(root),
        protected_dirs: &[],
        compiled: &project.compiled,
        targets: BTreeSet::from(["t"]),
        tools,
        configs: std::slice::from_ref(&project.file),
        search: OsStr::new("/usr/bin:/bin"),
        project: &project.project,
    }
}

fn snapshot_project(project: &fastgate_workspace::config::Loaded) -> Result<RunInputs, Unkeyable> {
    let request = request_for_project(project, &project.root, &[]);
    collect_run(&request, &[], deadline(), &[], None)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(2)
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

#[cfg(unix)]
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

const EXCLUDED_TREE: &str = r#""app/node_modules", "app/node_modules/**""#;

fn owned_tree(except: &str, reads: &str, later: &str) -> Fixture {
    let mut fixture = Fixture::new("", "default", None);
    let root = &fixture.project.root;
    let config = format!(
        "{}\nreads = [{reads}]\n\n[[rule]]\npaths = [\"app/**\"]\nexcept = [{except}]\nowner = \"t\"\n{later}",
        fs::read_to_string(&fixture.project.file).unwrap()
    );
    let config = if config.contains("[cache]") {
        config.replacen("[cache]", "[cache]\ngit-ignore = false", 1)
    } else {
        format!("{config}\n[cache]\ngit-ignore = false\n")
    };
    fs::write(&fixture.project.file, config).unwrap();
    fs::write(root.join(".git/info/exclude"), "/app/\n/dependency/\n").unwrap();
    fs::create_dir_all(root.join("app/node_modules-copy")).unwrap();
    fs::write(root.join("app/node_modules-copy/source.txt"), "before").unwrap();
    fixture.project = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
    fixture
}

#[cfg(unix)]
fn linked_dependencies(except: &str) -> Fixture {
    let fixture = owned_tree(except, "", "\n[cache]\ndefault-excludes = false\n");
    let root = &fixture.project.root;
    fs::create_dir(root.join("dependency")).unwrap();
    std::os::unix::fs::symlink("../dependency", root.join("app/node_modules")).unwrap();
    fixture
}

fn prime_run(fixture: &Fixture) {
    let inputs = fixture.run_inputs().unwrap();
    fixture
        .results
        .remember(
            &fixture.project.root,
            &fixture.results.begin("t").unwrap(),
            "declared",
            "previous",
            inputs,
        )
        .unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Hit(id) if id == "previous"
    ));
}

#[cfg(unix)]
#[test]
fn a_fully_excluded_linked_directory_allows_a_declared_run_hit() {
    prime_run(&linked_dependencies(EXCLUDED_TREE));
}

#[cfg(unix)]
#[test]
fn a_file_outside_the_exclusion_still_invalidates_the_run() {
    let fixture = linked_dependencies(EXCLUDED_TREE);
    prime_run(&fixture);
    fs::write(
        fixture
            .project
            .root
            .join("app/node_modules-copy/source.txt"),
        "after",
    )
    .unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

#[cfg(unix)]
#[test]
fn excluding_only_the_descendants_does_not_prune_a_linked_directory() {
    let fixture = linked_dependencies(r#""app/node_modules/**""#);
    match fixture.run_inputs() {
        Err(why) => assert!(why.0.contains("linked directory"), "{}", why.0),
        Ok(_) => panic!("a partially excluded link was pruned"),
    }
}

#[test]
fn independent_reads_and_owners_still_stamp_files_in_an_excluded_tree() {
    let fixture = owned_tree(
        EXCLUDED_TREE,
        r#""app/node_modules/read.*""#,
        "\n[[rule]]\npaths = [\"app/node_modules/owned.*\"]\nowner = \"t\"\n",
    );
    let root = fixture.project.root.join("app/node_modules");
    fs::create_dir(&root).unwrap();
    for name in ["read.txt", "owned.txt", "excluded.txt"] {
        fs::write(root.join(name), name).unwrap();
    }
    let inputs = fixture.run_inputs().unwrap();
    let has = |name: &str| {
        let path = Path::new("app/node_modules").join(name);
        inputs.iter().any(|input| input.key().0 == path)
    };
    assert!(has("read.txt"));
    assert!(has("owned.txt"));
    assert!(!has("excluded.txt"));
}

mod git_ignore;
