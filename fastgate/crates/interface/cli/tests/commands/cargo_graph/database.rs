//! A file of a test database narrows no other Rust target: it runs every package of the targets
//! on the database, and a plain target in the same change keeps the scope its own files give it.

use super::json_with;
use super::scope::{scoped_workspace, scoped_workspace_in};
use crate::common::{LIGHT_JOBS, Sample, commit, fixture, write};
use fastgate_db::test_fixture::Fixture;

/// The plain `workspace` target, and a `store` target on the database `d`, each in its own
/// boundary. `plain` adds paths to the plain target's boundary.
fn project(guard: &Fixture, plain: &str) -> (Sample, String, std::path::PathBuf) {
    let home = tempfile::tempdir_in(guard.path()).expect("fixture home");
    let sample = scoped_workspace_in(Sample::with_home(home));
    let root = sample.dir.path();
    write(root, "db/seed.sql", "-- one\n");
    let config = format!(
        "[boundary.lane-workspace]\npaths = ['**/*.rs', 'Cargo.toml'{plain}]\n\
         [target.workspace]\nrunner = 'rust'\nboundary = 'lane-workspace'\n\
         [boundary.lane-store]\npaths = ['store/**']\n\
         [target.store]\nrunner = 'rust'\nboundary = 'lane-store'\n\
         manifest = 'consumer/Cargo.toml'\ndatabase = 'd'\n\
         [database.d]\nimage = 'postgres:19.0-alpine'\nschemas = ['test_d']\n\
         inputs = ['db/seed.sql']\nbuild-template = ['true']\n"
    );
    write(root, "fastgate.toml", &crate::common::bounded(config));
    commit(root, "a database beside the workspace");
    let calls = root.join(".git/build-calls");
    let path = fixture::cargo_shim(
        sample.home.path(),
        &format!(r#"if [ "$1" = test ]; then printf '%s\n' "$*" >> {calls:?}; fi"#),
    );
    write(root, "consumer/src/lib.rs", "pub fn changed() {}\n");
    write(root, "db/seed.sql", "-- two\n");
    (sample, path, calls)
}

/// The packages that each build of the run of the change asks Cargo for, for the plain target,
/// with none for its whole workspace.
fn plain_builds(sample: &Sample, path: &str, calls: &std::path::Path) -> Vec<Vec<String>> {
    let args = ["run", "workspace", "store", "--changed", "HEAD"];
    let (run, _) = json_with(sample, &args, &[LIGHT_JOBS, ("PATH", path)]);
    let output = std::fs::read_to_string(calls).unwrap_or_default();
    let builds: Vec<Vec<String>> = output
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|args| args.contains(&"--no-run"))
        .filter(|args| !args.iter().any(|arg| arg.ends_with("consumer/Cargo.toml")))
        .map(|args| {
            let packages = args.windows(2).filter(|pair| pair[0] == "-p");
            packages.map(|pair| pair[1].to_owned()).collect()
        })
        .collect();
    assert!(
        !builds.is_empty(),
        "a build of the plain target: {output}\n{run}"
    );
    builds
}

/// Both runs can start a real shared server. Drop the sample before its database guard,
/// including when a build assertion unwinds.
fn check_builds(plain: &str, expected: &[&str]) {
    let guard = Fixture::new().expect("database fixture");
    let (sample, path, calls) = project(&guard, plain);
    assert!(
        sample.home.path().starts_with(guard.path()),
        "database outside the fixture"
    );
    for build in plain_builds(&sample, &path, &calls) {
        assert_eq!(build, expected);
    }
}

#[test]
fn a_database_file_widens_only_the_targets_on_the_database() {
    check_builds("", &["consumer"]);
}

#[test]
fn a_database_file_the_plain_target_owns_still_widens_it() {
    check_builds(", 'db/**'", &[]);
}

/// Two targets on database `a`, one on `b`, a plain target, and a command target that owns the
/// two databases' folders, each in a boundary of its own. Each database keeps a second file.
fn two_databases() -> Sample {
    let sample = scoped_workspace();
    let root = sample.dir.path();
    for file in ["a/1.sql", "a/2.sql", "b/1.sql"] {
        write(root, file, "-- one\n");
    }
    let rust = |name: &str, database: &str| {
        format!(
            "[boundary.lane-{name}]\npaths = ['{name}/**']\n\
             [target.{name}]\nrunner = 'rust'\nboundary = 'lane-{name}'\n{database}"
        )
    };
    let database = |name: &str| {
        format!(
            "[database.{name}]\nimage = 'postgres:19.0-alpine'\nschemas = ['test_{name}']\n\
             inputs = ['{name}/*.sql']\nbuild-template = ['true']\n"
        )
    };
    let config = [
        rust("one", "database = 'a'\n"),
        rust("two", "database = 'a'\n"),
        rust("three", "database = 'b'\n"),
        rust("plain", ""),
        "[boundary.lane-data]\npaths = ['a/**', 'b/**']\n\
         [target.data]\nrunner = 'command'\nboundary = 'lane-data'\ncommand = ['true']\n"
            .to_owned(),
        database("a"),
        database("b"),
    ];
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(config.concat()),
    );
    commit(root, "two databases");
    sample
}

/// The targets that `plan --changed HEAD` runs.
fn planned(sample: &Sample) -> Vec<String> {
    let (plan, exit) = json_with(sample, &["plan", "--changed", "HEAD"], &[LIGHT_JOBS]);
    assert_eq!(exit, 0, "{plan}");
    let targets = plan["targets"].as_array().expect("targets");
    let names = targets
        .iter()
        .map(|t| t["name"].as_str().expect("a name").to_owned());
    names.collect()
}

#[test]
fn a_file_moved_between_databases_runs_the_targets_of_both() {
    let every = ["data", "one", "three", "two"];
    // A staged move.
    let sample = two_databases();
    let root = sample.dir.path();
    crate::common::git(root, &["mv", "a/2.sql", "b/2.sql"]);
    assert_eq!(planned(&sample), every);
    // An unstaged deletion and a destination Git does not track yet.
    let sample = two_databases();
    let root = sample.dir.path();
    std::fs::remove_file(root.join("a/2.sql")).unwrap();
    write(root, "b/2.sql", "-- one\n");
    assert_eq!(planned(&sample), every);
    // A move inside one database runs only its own targets.
    let sample = two_databases();
    crate::common::git(sample.dir.path(), &["mv", "a/2.sql", "a/3.sql"]);
    assert_eq!(planned(&sample), ["data", "one", "two"]);
}

/// Git names no ignored file, so a new seed that Git ignores selects nothing by itself. A target
/// that counts such files says so with `include-ignored`, and the change then looks it up.
#[test]
fn an_ignored_seed_selects_the_target_that_counts_ignored_files() {
    assert_eq!(
        planned(&ignored_seed("include-ignored = ['db/*.sql']\n")),
        ["api"]
    );
    assert_eq!(planned(&ignored_seed("")), Vec::<String>::new());
}

/// A project with a new seed that Git ignores, whose target `api` says `counts`.
fn ignored_seed(counts: &str) -> Sample {
    let sample = scoped_workspace();
    let root = sample.dir.path();
    write(root, ".gitignore", "db/local.sql\n");
    write(root, "db/1.sql", "-- one\n");
    let config = format!(
        "[boundary.lane-api]\npaths = ['api/**']\n\
         [target.api]\nrunner = 'rust'\nboundary = 'lane-api'\ndatabase = 'd'\n{counts}\
         [boundary.lane-db]\npaths = ['db/**']\n\
         [target.data]\nrunner = 'command'\nboundary = 'lane-db'\ncommand = ['true']\n\
         [database.d]\nimage = 'postgres:19.0-alpine'\nschemas = ['test_d']\n\
         inputs = ['db/*.sql']\nbuild-template = ['true']\n"
    );
    write(root, "fastgate.toml", &crate::common::bounded(config));
    commit(root, "a database with an ignored seed");
    write(root, "db/local.sql", "-- generated\n");
    sample
}
