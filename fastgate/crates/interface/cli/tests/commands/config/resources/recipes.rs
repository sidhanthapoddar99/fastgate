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
    let p = Project::new(&[("fastgate.toml", "[share]\nmemory = '2GiB'\n")]);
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
        format!("command = ['cat', '{name}']\nthreads = 3")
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
                 threads = 3\nresources = ['{name}']\n"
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
