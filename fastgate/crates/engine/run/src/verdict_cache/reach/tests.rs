mod built;
mod commands;
mod evidence;
mod modules;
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
    fastgate_base::test_git::git(dir.path(), &["init", "-q"]);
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
    let top = files.root().to_str().expect("a plain path").to_owned();
    let env = [("TOOLS".into(), "tools".into()), ("TOP".into(), top)].into();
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
    )
    .map_err(|why| why.0)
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
        let result = from(dir.path(), cwd, argv);
        if matches!(place, "tools/unit" | "package.json" | "web/package.json") {
            assert!(result.unwrap().git_selection, "{argv:?}");
            continue;
        }
        let why = result.expect_err("it chooses");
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
        ("calls.sh", "sh up.sh\n"),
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
    let called = from(dir.path(), "", &["sh", "calls.sh"]).expect_err("no promise");
    let cause = "`docker` in `up.sh` has a state that no file shows (called from `calls.sh`). ";
    assert!(called.contains(cause), "{called}");
    let fake = "only calls a fake `docker`, write `container-images: []`";
    assert!(called.ends_with(fake), "{called}");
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
fn facts_and_pass_decisions_agree_with_and_without_reasons() {
    let dir = checkout(&[
        ("plain.sh", "true\n"),
        ("docker.sh", "docker ps\n"),
        (
            "docker_host.sh",
            "docker --host unix:///var/run/docker.sock ps\n",
        ),
        ("podman.sh", "podman images\n"),
        ("git.sh", "git describe --tags\n"),
        ("eval.sh", "eval \"$1\"\n"),
        ("ssh.sh", "ssh box true\n"),
        ("kube.sh", "kubectl get pods\n"),
        ("choose.sh", "pytest --lf\n"),
        ("combo.sh", "sh docker.sh\nsh git.sh\nsh docker_host.sh\n"),
        (
            "py_docker.py",
            "import subprocess\nsubprocess.run(['docker', 'ps'])\n",
        ),
        (
            "py_host.py",
            "import subprocess\nsubprocess.run(['docker', '--host', 'unix:///var/run/docker.sock', 'ps'])\n",
        ),
    ]);
    let repo = Repo::open(dir.path()).expect("a checkout");
    let until = Instant::now() + Duration::from_secs(60);
    let files = Files::look(
        &repo,
        &dir.path().join(".git/index-of-files"),
        &Default::default(),
        until,
    )
    .expect("a look");
    let env = std::collections::BTreeMap::new();
    let cases: &[&[&str]] = &[
        &["true"],
        &["docker", "ps"],
        &["docker", "--host", "tcp://remote:2375", "ps"],
        &["podman", "ps"],
        &["git", "status"],
        &["ssh", "box", "true"],
        &["pytest", "--lf"],
        &["sh", "plain.sh"],
        &["sh", "docker.sh"],
        &["sh", "docker_host.sh"],
        &["sh", "podman.sh"],
        &["sh", "git.sh"],
        &["sh", "eval.sh"],
        &["sh", "ssh.sh"],
        &["sh", "kube.sh"],
        &["sh", "choose.sh"],
        &["sh", "combo.sh"],
        &["python3", "py_docker.py"],
        &["python3", "py_host.py"],
    ];
    for containers in [false, true] {
        for everything in [false, true] {
            let allowed = Allowed {
                containers,
                everything,
            };
            for &argv in cases {
                let words: Vec<String> = argv.iter().map(|&w| w.to_owned()).collect();
                let sources = super::Sources::default();
                let full = super::walk(
                    &sources,
                    &files,
                    allowed,
                    true,
                    [(files.root().to_path_buf(), words.clone(), &env)],
                );
                let light = super::walk(
                    &sources,
                    &files,
                    allowed,
                    false,
                    [(files.root().to_path_buf(), words, &env)],
                );
                assert_eq!(full.found, light.found, "allowed={allowed:?} argv={argv:?}");
                // When containers are disallowed, neither path may record an engine.
                if !containers {
                    assert!(
                        full.found.engines.is_empty(),
                        "allowed={allowed:?} argv={argv:?}: {:?}",
                        full.found
                    );
                }
            }
        }
    }
}

#[test]
fn first_computed_agrees_between_full_follow_and_follow_to_doubt() {
    let dir = checkout(&[
        (
            "multi.sh",
            "#!/bin/sh\n\"$FIRST\"\n:\n:\n:\n:\n:\n:\n:\n\"$TENTH\"\nsh a.sh\n",
        ),
        ("a.sh", "\"$LATER\"\n"),
    ]);
    let repo = Repo::open(dir.path()).expect("a checkout");
    let until = Instant::now() + Duration::from_secs(60);
    let files = Files::look(
        &repo,
        &dir.path().join(".git/index-of-files"),
        &Default::default(),
        until,
    )
    .expect("a look");
    let env = std::collections::BTreeMap::new();
    let words: Vec<String> = ["sh", "multi.sh"].into_iter().map(str::to_owned).collect();
    let sources = super::Sources::default();
    let full = super::followed(
        &sources,
        &files,
        [(files.root().to_path_buf(), words.clone(), &env)],
    );
    let mut doubt = super::followed_to_doubt(
        &sources,
        &files,
        [(files.root().to_path_buf(), words, &env)],
    );
    assert!(full.first_computed.is_some());
    assert_eq!(full.first_computed, doubt.first_computed);
    assert_eq!(full.first_computed, doubt.computed.pop_first());
}
