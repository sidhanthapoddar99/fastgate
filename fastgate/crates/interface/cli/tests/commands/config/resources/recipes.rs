//! The skill's resource recipes: each one loads and checks clean, and the Docker and Compose ones
//! run on a real daemon.
use super::*;
use std::{fs, path::PathBuf};

mod live;

fn recipes() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/recipes")
}

/// The files of `dir` whose name ends in `suffix`, as (name, text).
fn files(dir: &Path, suffix: &str) -> Vec<(String, String)> {
    let mut found: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| (entry.file_name().into_string().unwrap(), entry.path()))
        .filter(|(name, _)| name.ends_with(suffix))
        .map(|(name, path)| (name, fs::read_to_string(path).unwrap()))
        .collect();
    found.sort_unstable();
    found
}

/// A project that holds the recipes as the skill says to copy them, with one target for each of
/// `names`. `boundary` gives a target's own lines.
fn project(names: &[&str], target: impl Fn(&str) -> String) -> Project {
    let dir = recipes();
    // Small, because the live cases may run beside others in a narrow grant.
    let p = Project::new(&[("fastgate.toml", "[machine]\nmemory = '2GiB'\n")]);
    let root = p.dir.path();
    let mut boundary = "paths = ['client.py']\n".to_owned();
    for name in names {
        let text = fs::read_to_string(dir.join(format!("{name}.yaml"))).unwrap();
        common::write(root, &format!(".fastgate/resources/{name}.yaml"), &text);
        boundary += &format!(
            "[target.{name}]\nrunner = 'command'\nresources = ['{name}']\n{}\n",
            target(name)
        );
    }
    for (name, text) in files(&dir, ".sh") {
        common::write(root, &format!(".fastgate/resources/scripts/{name}"), &text);
    }
    for (name, text) in files(&dir.join("compose-files"), ".yaml") {
        common::write(root, &name, &text);
    }
    common::write(root, "compose.yaml", live::DEVELOPMENT);
    common::write(root, "migrations/1.sql", "SELECT 1;\n");
    common::write(root, ".fastgate/boundaries/app.toml", &boundary);
    p
}

#[test]
fn every_recipe_loads_and_checks_without_a_warning_about_its_files() {
    let shipped = files(&recipes(), ".yaml");
    let names: Vec<_> = shipped
        .iter()
        .map(|(name, _)| name.trim_end_matches(".yaml"))
        .collect();
    assert!(names.contains(&"docker") && names.contains(&"compose-modifier"));
    let p = project(&names, |name| {
        format!("command = ['cat', '{name}']\nparallel = true")
    });
    common::commit(p.dir.path(), "the recipes");
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(out.status.success(), "{doc:#}");
    clean(&doc);
}

/// The YAML and TOML blocks of the skill's page on resources whose first line names their file.
fn examples() -> Vec<(String, String)> {
    let pages = files(&recipes().join("../references"), "_resources.md");
    let [(_, page)] = pages.as_slice() else {
        panic!("one page on resources")
    };
    let blocks = page.split("```").skip(1).step_by(2);
    blocks
        .filter_map(|block| {
            let (_, text) = block.split_once('\n')?;
            let first = text.lines().next()?.strip_prefix("# .fastgate/")?;
            let name = first.split([',', ' ']).next()?;
            Some((format!(".fastgate/{name}"), text.to_owned()))
        })
        .collect()
}

#[test]
fn every_example_on_the_page_loads_and_checks_clean() {
    let examples = examples();
    let p = Project::new(&[("fastgate.toml", "")]);
    let root = p.dir.path();
    let mut boundary = "paths = ['more/**']\n".to_owned();
    let mut count = 0;
    for (path, text) in &examples {
        common::write(root, path, text);
        if let Some(path) = path.strip_suffix(".yaml") {
            count += 1;
            let name = path.rsplit('/').next().unwrap();
            boundary += &format!(
                "[target.with-{name}]\nrunner = 'command'\ncommand = ['cat', '{name}']\n\
                 parallel = true\nresources = ['{name}']\n"
            );
        }
    }
    assert!(count >= 4, "{count} resource examples");
    common::write(root, ".fastgate/boundaries/more.toml", &boundary);
    for file in [
        "bin/mail",
        "bin/search",
        "fixtures/orders.sql",
        "fixtures/catalog.json",
    ] {
        common::write(root, file, "");
    }
    common::commit(root, "the examples");
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert!(out.status.success(), "{doc:#}");
    clean(&doc);
}

/// FG2061 is a resource no target uses, FG2062 a file its commands name but `inputs` leaves out.
#[track_caller]
fn clean(doc: &Value) {
    for diagnostic in doc["diagnostics"].as_array().unwrap() {
        let code = diagnostic["code"].as_str().unwrap();
        assert!(!["FG2061", "FG2062"].contains(&code), "{diagnostic}");
    }
}

/// A Docker that did not answer proves nothing, so each query of the helper must count.
#[test]
fn the_docker_helper_fails_when_any_of_its_queries_fails() {
    let dir = tempfile::tempdir().unwrap();
    // Answers every query with one word, but fails the one whose first word is $BROKEN.
    let fake = "#!/bin/sh\n[ \"$1\" != \"$BROKEN\" ] || exit 1\n\
                [ \"$1\" = compose ] || [ \"$1\" = image ] || exit 0\necho word\n";
    common::write_script(&dir.path().join("docker"), fake);
    let search = format!("{}:/usr/bin:/bin", dir.path().display());
    let run = |args: &[&str], broken: &str| {
        let mut command = Command::new("/bin/sh");
        command.arg(recipes().join("docker.sh")).args(args);
        command.env("PATH", &search).env("BROKEN", broken);
        command.output().unwrap().status.success()
    };
    for (args, queries) in [
        (&["removed", "a=b"][..], &["ps", "network", "volume"][..]),
        (&["remove", "a=b"], &["ps"]),
        (&["images", "--file", "x.yaml"], &["compose", "image"]),
    ] {
        assert!(run(args, "none"), "{args:?}");
        for query in queries {
            assert!(
                !run(args, query),
                "{args:?} hides a failed `docker {query}`"
            );
        }
    }
}

/// What the PostgreSQL helper answers for `verb` when Docker holds a server that `$KILLED` says was
/// killed for memory. Everything asked of the server fails, as it does once the server is dead. The
/// calls are in `calls`.
struct Postgres {
    dir: tempfile::TempDir,
}

impl Postgres {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fake = "#!/bin/sh\necho \"$*\" >> \"$CALLS\"\ncase $1 in\n\
            inspect) echo \"$KILLED 0 box\" ;;\n\
            create) echo box ;;\n\
            ps) case $2 in -aq) echo box ;; esac ;;\n\
            port) echo 127.0.0.1:5 ;;\n\
            exec) exit 1 ;;\nesac\n";
        common::write_script(&dir.path().join("docker"), fake);
        // Found before the machine's own client, and as dead as the server.
        common::write_script(&dir.path().join("psql"), "#!/bin/sh\nexit 2\n");
        Self { dir }
    }

    /// The whole answer, and what Docker was asked.
    fn answer(&self, verb: &[&str], killed: bool, env: &[(&str, &str)]) -> (bool, String, String) {
        let root = self.dir.path();
        let calls = root.join("calls");
        fs::write(&calls, "").unwrap();
        fs::write(root.join("server"), "box\n5\nsecret\n\n").unwrap();
        let mut command = Command::new("/bin/sh");
        command.arg(recipes().join("postgres.sh")).args(verb);
        command
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .env("CALLS", &calls)
            .env("KILLED", killed.to_string())
            .env("FASTGATE_ID", "one")
            .env("FASTGATE_DIR", root)
            .env("FASTGATE_PREPARED", root)
            .env("FASTGATE_ENV", root.join("env"))
            .env_remove("FASTGATE_MEMORY")
            .env_remove("MEMORY")
            .envs(env.iter().copied());
        let out = command.output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(&out));
        (
            out.status.success(),
            said,
            fs::read_to_string(calls).unwrap(),
        )
    }
}

#[test]
fn the_postgres_helper_says_when_its_server_was_killed_for_memory() {
    let postgres = Postgres::new();
    for killed in [true, false] {
        // A step that needs the server fails. One that gives something back does not.
        for (verb, passes) in [
            (&["server", "image"][..], false),
            (&["seal"], false),
            (&["ready"], false),
            (&["copy"], false),
            (&["drop"], true),
            (&["release"], true),
        ] {
            let (passed, said, calls) = postgres.answer(verb, killed, &[]);
            assert_eq!(passed, passes, "{verb:?}: {said}");
            assert_eq!(
                said.contains("killed for memory"),
                killed,
                "{verb:?}: {said}"
            );
            if verb == ["release"] {
                assert!(calls.contains("rm -f -v box"), "{calls}");
                assert!(killed || said.is_empty(), "{said}");
            }
        }
    }
}

/// Docker hears of a kill only a moment after it, so the container's own count is what a script goes
/// by while the container runs. The process here is one that Docker says is the container's, and is
/// not: its cgroup does not carry the container's ID, so nothing on this machine is read for it.
#[test]
fn both_helpers_see_a_kill_that_docker_has_not_heard_of() {
    let dir = tempfile::tempdir().unwrap();
    let fake = "#!/bin/sh\ncase $1 in\n\
        inspect) echo \"false $PID box\" ;;\n\
        ps) echo box ;;\n\
        exec) printf 'max 9\\noom 1\\noom_kill %s\\noom_group_kill 0\\n' \"$COUNT\" ;;\nesac\n";
    common::write_script(&dir.path().join("docker"), fake);
    let search = format!("{}:/usr/bin:/bin", dir.path().display());
    let running = std::process::id().to_string();
    for (script, args) in [
        ("docker.sh", &["killed", "a=b"][..]),
        ("docker.sh", &["remove", "a=b"]),
        ("postgres.sh", &["release"]),
    ] {
        for (pid, count, killed) in [
            (running.as_str(), "2", true),
            (&running, "0", false),
            // A container that no longer runs has no count left to read.
            ("0", "2", false),
        ] {
            let mut command = Command::new("/bin/sh");
            command.arg(recipes().join(script)).args(args);
            command
                .env("PATH", &search)
                .env("PID", pid)
                .env("COUNT", count)
                .env("FASTGATE_ID", "one")
                .env("FASTGATE_DIR", dir.path());
            let out = command.output().unwrap();
            let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(&out));
            assert_eq!(
                said.contains("killed for memory"),
                killed,
                "{script} {args:?} for {count}: {said}"
            );
        }
    }
}

/// Docker starts its answers anew with each start of a container. A restart alone says nothing,
/// because a service may well restart until the one it needs is up.
#[test]
fn a_restarted_container_counts_when_docker_saw_the_kernel_kill() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let fake = "#!/bin/sh\necho \"$*\" >> \"$CALLS\"\ncase $1 in\n\
        inspect) echo \"false 0 box $RESTARTS 2026-12-24T01:37:01.1Z\" ;;\n\
        ps) echo box ;;\n\
        events) echo \"$SAW\" ;;\nesac\n";
    common::write_script(&dir.path().join("docker"), fake);
    for (restarts, saw, killed) in [("2", "oom", true), ("2", "", false), ("0", "oom", false)] {
        fs::write(&calls, "").unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .arg(recipes().join("docker.sh"))
            .args(["killed", "a=b"]);
        command
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("CALLS", &calls)
            .env("RESTARTS", restarts)
            .env("SAW", saw);
        let out = command.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert_eq!(
            said.contains("killed for memory"),
            killed,
            "{restarts}: {said}"
        );
        let calls = fs::read_to_string(&calls).unwrap();
        assert_eq!(calls.contains("events "), restarts != "0", "{calls}");
    }
}

/// Docker keeps saying that a kept server was killed for memory once. Only how it ended tells
/// whether it was again.
#[test]
fn an_old_kill_is_not_told_again_of_a_kept_server_that_ended() {
    let postgres = Postgres::new();
    let root = postgres.dir.path();
    let fake = "#!/bin/sh\ncase $1 in\n\
        inspect) echo \"true 0 box $CODE\" ;;\n\
        ps) echo box ;;\nesac\n";
    common::write_script(&root.join("docker"), fake);
    for (seen, code, killed) in [("1", "0", false), ("1", "137", true), ("0", "0", true)] {
        fs::write(root.join("kills"), format!("{seen}\n")).unwrap();
        let (passed, said, _) = postgres.answer(&["release"], true, &[("CODE", code)]);
        assert!(passed, "{said}");
        assert_eq!(
            said.contains("killed for memory"),
            killed,
            "{seen} {code}: {said}"
        );
    }
}

#[test]
fn the_postgres_helper_holds_its_server_to_the_memory_of_the_resource() {
    let postgres = Postgres::new();
    for (env, limit) in [
        (&[("FASTGATE_MEMORY", "805306368")][..], "805306368"),
        (&[("MEMORY", "512m")], "512m"),
        (&[], "3g"),
    ] {
        let (_, _, calls) = postgres.answer(&["server", "image"], false, env);
        let wanted = format!("--memory {limit} --memory-swap {limit} ");
        assert!(calls.contains(&wanted), "{calls}");
        assert!(!calls.contains("--rm"), "{calls}");
    }
    let both = [("FASTGATE_MEMORY", "805306368"), ("MEMORY", "512m")];
    let (passed, said, calls) = postgres.answer(&["server", "image"], false, &both);
    assert!(!passed && said.contains("Remove MEMORY"), "{said}");
    assert_eq!(calls, "", "nothing was started");
}
