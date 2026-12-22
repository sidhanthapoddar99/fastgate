mod commands;
mod evidence;
mod routes;

use super::{Allowed, Reach, reach};
use fastgate_cache::files::Files;
use fastgate_workspace::git::Repo;
use std::path::Path;
use std::time::{Duration, Instant};

/// A checkout of `files`, where `data/` is ignored.
fn checkout(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a folder");
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        std::fs::write(path, text).expect("written");
    };
    write(".gitignore", "/data/\n");
    files.iter().for_each(|(path, text)| write(path, text));
    let git = fastgate_base::test_git::command(dir.path())
        .args(["init", "-q"])
        .status();
    assert!(git.expect("git starts").success());
    dir
}

/// What `argv` reaches, started in the folder `cwd` of `dir`.
fn from(dir: &Path, cwd: &str, argv: &[&str]) -> Result<Reach, String> {
    with_images(dir, cwd, argv, false)
}

/// The same for a target that names the images of its containers, when `images` says so.
fn with_images(dir: &Path, cwd: &str, argv: &[&str], images: bool) -> Result<Reach, String> {
    let repo = Repo::open(dir).expect("a checkout");
    let until = Instant::now() + Duration::from_secs(60);
    let files = Files::look(
        &repo,
        &dir.join(".git/index-of-files"),
        &Default::default(),
        until,
    );
    let files = files.expect("a look");
    let env = [("TOOLS".to_owned(), "tools".to_owned())].into();
    let argv = argv.iter().map(|&word| word.to_owned()).collect();
    let allowed = Allowed {
        containers: images,
        ..Allowed::default()
    };
    reach(
        &Default::default(),
        &files,
        allowed,
        [(files.root().join(cwd), argv, &env)],
        |_| {},
        None,
    )
    .map_err(|why| why.0)
}

#[test]
fn native_database_before_rename_alone_reaches_the_script_scan() {
    use fastgate_workspace::config::{Find, LoadOptions, load, migrate::write_test_project};
    let root = checkout(&[
        ("setup.sh", "sh helper.sh"),
        ("helper.sh", "docker compose up"),
    ]);
    write_test_project(
        root.path().join("fastgate.toml"),
        r#"
[boundary.suite]
paths = ["**"]
[target.db]
boundary = "suite"
runner = "rust"
database = "d"
[database.d]
image = "postgres:18"
schemas = ["seed"]
inputs = ["m.sql"]
build-template = ["true"]
before-rename = { command = ["sh", "setup.sh"] }
"#,
    )
    .unwrap();
    let loaded = load(&LoadOptions::files_only(Find::Upward(root.path().into()))).unwrap();
    let commands = super::super::snapshot::hooks(&loaded, &loaded.config.runs["db"]);
    let [command] = commands.as_slice() else {
        panic!("expected only the before-rename hook");
    };
    let words = command.iter().map(String::as_str).collect::<Vec<_>>();
    let why = from(root.path(), "", &words).expect_err("undeclared container");
    assert!(why.contains("`docker` in `helper.sh`"), "{why}");
}

#[test]
fn a_choice_is_found_in_every_file_that_the_command_reaches() {
    let dir = checkout(&[
        (
            "run.sh",
            "#!/bin/sh\n# --lf is for people\nexec \"$ROOT/tools/unit\"\n",
        ),
        ("tools/unit", "pytest $(git diff --name-only main)\n"),
        (
            "Makefile",
            "unit: prepare\n\tsh run.sh\nprepare:\n\ttrue\nplain:\n\tpytest\n",
        ),
        (
            "justfile",
            "quick *args:\n    pytest --lf\nall:\n    pytest\n",
        ),
        (
            "package.json",
            r#"{"scripts": {"test": "npm run unit", "unit": "jest -o", "all": "jest"}}"#,
        ),
        (
            "web/package.json",
            r#"{"name": "web", "scripts": {"part": "vitest --changed"}}"#,
        ),
        (
            "py/pyproject.toml",
            "[tool.pytest.ini_options]\naddopts = [\n  '-q',\n  '--lf',\n]\nx = 1\n",
        ),
        ("tools/pick.py", "subprocess.run(['pytest', '--testmon'])\n"),
    ]);
    for (cwd, argv, place) in [
        ("", &["sh", "run.sh"][..], "tools/unit"),
        ("", &["sh", "-c", "$TOOLS/unit"], "tools/unit"),
        ("", &["sh", "-c", "${TOOLS}/unit"], "tools/unit"),
        ("", &["make", "unit"], "tools/unit"),
        ("", &["make"], "tools/unit"),
        ("", &["just", "quick"], "justfile"),
        ("", &["npm", "test"], "package.json"),
        ("", &["npm", "t"], "package.json"),
        (
            "",
            &["npm", "--prefix", "web", "run", "part"],
            "web/package.json",
        ),
        (
            "",
            &["npm", "--prefix=web", "run", "part"],
            "web/package.json",
        ),
        ("", &["sh", "-c", "cd web && pnpm part"], "web/package.json"),
        ("", &["pnpm", "-r", "part"], "web/package.json"),
        ("py", &["pytest"], "py/pyproject.toml"),
        ("", &["python3", "tools/pick.py"], "tools/pick.py"),
    ] {
        let why = from(dir.path(), cwd, argv).expect_err("it chooses");
        assert!(
            why.contains(&format!("` in `{place}` chooses")),
            "{argv:?}: {why}"
        );
    }
    for argv in [
        &["make", "plain"][..],
        &["just", "all"],
        &["npm", "run", "all"],
        &["pytest"],
    ] {
        let found = from(dir.path(), "", argv).expect("it runs all of its tests");
        assert!(!found.git, "{argv:?}: {found:?}");
    }
}

#[test]
fn a_program_with_a_state_of_its_own_is_found_where_it_is_started() {
    let dir = checkout(&[
        (
            "Makefile",
            "test: up\n\tpytest\nup:\n\tdocker compose up -d\nlint:\n\truff check\n",
        ),
        ("README.md", "Start it with docker.\n"),
    ]);
    let why = from(dir.path(), "", &["make", "test"]).expect_err("a container");
    assert!(why.contains("`docker` in `Makefile`"), "{why}");
    assert!(from(dir.path(), "", &["/usr/bin/podman", "run", "x"]).is_err());
    assert!(from(dir.path(), "", &["make", "lint"]).is_ok());
    assert!(from(dir.path(), "", &["vale", "README.md"]).is_ok());
}

#[test]
fn a_target_that_names_its_images_may_start_containers_but_nothing_else_elsewhere() {
    let dir = checkout(&[
        (
            "up.sh",
            "docker compose up -d --wait\npytest\ndocker compose down -v\n",
        ),
        ("far.sh", "docker --context build-box compose up -d\n"),
        ("set.sh", "export DOCKER_HOST=ssh://box\npodman run x\n"),
        ("pods.sh", "docker build .\nkubectl apply -f x\n"),
    ]);
    let named = |argv: &[&str]| with_images(dir.path(), "", argv, true);
    for (argv, engines) in [
        (&["sh", "up.sh"][..], &["docker"][..]),
        (
            &["docker", "run", "--rm", "-c", "2", "postgres:17"],
            &["docker"],
        ),
        (&["docker", "exec", "db", "psql"], &["docker"]),
        (&["podman-compose", "up"], &["podman"]),
        (
            &["sh", "-c", "docker build . && podman run x"],
            &["docker", "podman"],
        ),
        (&["pytest"], &[]),
    ] {
        let found = named(argv).expect("its images are named");
        assert_eq!(found.engines, engines.iter().copied().collect(), "{argv:?}");
    }
    for (argv, why) in [
        (
            &["sh", "far.sh"][..],
            "`--context` in `far.sh` sends `docker`",
        ),
        (
            &["sh", "set.sh"],
            "`DOCKER_HOST=ssh://box` in `set.sh` sends `podman`",
        ),
        (&["docker", "-H", "ssh://box", "ps"], "`-H` sends `docker`"),
        (
            &["docker", "-l", "debug", "--host=x", "ps"],
            "`--host=x` sends",
        ),
        (&["sh", "pods.sh"], "`kubectl` in `pods.sh` has a state"),
        (&["ssh", "box", "docker", "ps"], "`ssh` has a state"),
    ] {
        let found = named(argv).expect_err("another place");
        assert!(found.contains(why), "{argv:?}: {found}");
    }
    let unnamed = from(dir.path(), "", &["sh", "up.sh"]).expect_err("no promise");
    assert!(unnamed.contains("`container-images` can name"), "{unnamed}");
}

#[test]
fn a_mention_of_git_and_what_cannot_be_followed_ask_for_gits_state() {
    let long = "x".repeat(300 << 10);
    let dir = checkout(&[
        ("version.sh", "git describe --tags\n"),
        ("eval.sh", "eval \"$1\"\n"),
        ("more.sh", ". \"$LIB/x\"\n"),
        ("long.sh", &long),
        ("a.sh", "sh b.sh"),
        ("b.sh", "sh c.sh"),
        ("c.sh", "sh d.sh"),
        ("d.sh", "sh e.sh"),
        ("e.sh", "true"),
        ("loop.sh", "sh loop.sh"),
        ("data/hidden.sh", "git log"),
    ]);
    let asks = |script: &str| from(dir.path(), "", &["sh", script]).expect("a key").git;
    for script in ["version.sh", "eval.sh", "more.sh", "long.sh", "a.sh"] {
        assert!(asks(script), "{script}");
    }
    for script in ["b.sh", "loop.sh", "data/hidden.sh", "absent.sh"] {
        assert!(!asks(script), "{script}");
    }
}

#[test]
fn a_command_that_reaches_a_database_session_always_runs() {
    let dir = checkout(&[
        ("run.sh", "#!/bin/sh\nexec sh tools/each.sh\n"),
        ("tools/each.sh", "fastgate wrap-db ./unit\n"),
        ("copy.sh", "fastgate db copy > url\n"),
        ("socket.sh", "./ask \"$FASTGATE_DB_CONTROL_SOCKET\"\n"),
        ("hook.sh", "psql \"$FASTGATE_DB_URL\" -f seed.sql\n"),
        ("db.sh", "./tool db session\n./db copy a b\n"),
    ]);
    let says = |argv: &[&str]| from(dir.path(), "", argv).err().unwrap_or_default();
    for (argv, word) in [
        (
            &["fastgate", "db", "session", "d", "--", "./unit"][..],
            "`fastgate db`",
        ),
        (&["/opt/bin/fastgate", "db", "status"], "`fastgate db`"),
        (&["sh", "run.sh"], "`wrap-db` in `tools/each.sh`"),
        (&["sh", "copy.sh"], "`fastgate db` in `copy.sh`"),
        (&["sh", "socket.sh"], "FASTGATE_DB_CONTROL_SOCKET"),
        (
            &["sh", "-c", "./ask $FASTGATE_DB_RUN_FILE"],
            "FASTGATE_DB_RUN_FILE",
        ),
        (
            &["./ask", "${FASTGATE_DB_WORKER_URLS}"],
            "FASTGATE_DB_WORKER_URLS",
        ),
        (&["sh", "db.sh"], "`fastgate db` in `db.sh`"),
    ] {
        let why = says(argv);
        assert!(why.contains(word), "{argv:?}: {why:?}");
        assert!(why.contains("a database session"), "{argv:?}: {why:?}");
    }
    for argv in [
        &["sh", "hook.sh"][..],
        &["./db", "copy", "a"],
        &["fastgate", "run", "db"],
    ] {
        assert_eq!(says(argv), "", "{argv:?}");
    }
}
