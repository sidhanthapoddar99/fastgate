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
    for diagnostic in doc["diagnostics"].as_array().unwrap() {
        // FG2061 is an unused resource, FG2062 a file the recipe forgot to list.
        let code = diagnostic["code"].as_str().unwrap();
        assert!(!["FG2061", "FG2062"].contains(&code), "{diagnostic}");
    }
}
