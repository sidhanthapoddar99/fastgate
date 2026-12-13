use super::*;

/// A checkout with these files.
pub(crate) fn checkout(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("checkout");
    std::fs::create_dir(dir.path().join(".git")).expect("the top of the checkout");
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        std::fs::write(path, text).expect("file");
    }
    dir
}

fn missing(files: &[(&str, &str)], cwd: &str) -> String {
    let dir = checkout(files);
    let cwd = dir.path().join(cwd);
    std::fs::create_dir_all(&cwd).expect("the folder of the target");
    tool(dir.path(), &cwd, "vitest", 3)
        .err()
        .expect("no such tool")
}

#[test]
fn the_tool_is_the_nearest_one_up_to_the_top_of_the_checkout() {
    let named = r#"{"version":"5.1.2","bin":{"vitest":"./vitest.mjs","other":"./o.mjs"}}"#;
    let dir = checkout(&[
        ("node_modules/vitest/package.json", named),
        (
            "apps/a/node_modules/vitest/package.json",
            r#"{"version":"4.0.0","bin":"cli.mjs"}"#,
        ),
        ("apps/b/package.json", "{}"),
    ]);
    let find = |cwd: &str| tool(dir.path(), &dir.path().join(cwd), "vitest", 3).expect(cwd);
    let near = find("apps/a");
    assert_eq!(near.version, "4.0.0");
    let own = dir.path().join("apps/a/node_modules/vitest/cli.mjs");
    assert_eq!(near.script, own);
    let shared = find("apps/b");
    assert_eq!(shared.version, "5.1.2");
    assert!(shared.script.ends_with("vitest/./vitest.mjs"));

    // Another checkout around this one is not its own: its packages are not in this one's key.
    let inner = dir.path().join("inner");
    std::fs::create_dir_all(inner.join(".git")).expect("a checkout inside");
    assert!(tool(&inner, &inner, "vitest", 3).is_err());
}

#[test]
fn a_missing_tool_names_the_install_command_of_the_project() {
    for (lockfile, command) in [
        ("pnpm-lock.yaml", "pnpm install"),
        ("yarn.lock", "yarn install"),
        ("bun.lock", "bun install"),
        ("bun.lockb", "bun install"),
        ("package-lock.json", "npm install"),
        ("readme", "npm install"),
    ] {
        let why = missing(&[(lockfile, "")], "apps/a");
        assert!(why.starts_with("vitest is not installed in "), "{why}");
        assert!(why.ends_with(&format!("Run `{command}`")), "{why}");
    }
    let why = missing(&[("yarn.lock", ""), (".pnp.cjs", "")], ".");
    assert!(why.contains("nodeLinker"), "{why}");
}

#[test]
fn a_tool_whose_reporter_interface_is_older_or_unknown_is_refused() {
    let package = "node_modules/vitest/package.json";
    let why = missing(&[(package, r#"{"version":"2.1.9","bin":"a"}"#)], ".");
    assert!(why.contains("vitest 2.1.9 is too old"), "{why}");
    assert!(missing(&[(package, r#"{"bin":"a"}"#)], ".").contains("too old"));
    assert!(missing(&[(package, "{")], ".").contains("could not be read"));
    assert!(missing(&[(package, r#"{"version":"3.0.0"}"#)], ".").contains("no program"));
}

fn mark(files: &[(&str, &str)]) -> Vec<String> {
    let dir = checkout(files);
    let found = marks(dir.path(), dir.path()).expect("marks");
    let names = found.into_iter().map(|mark| match mark {
        Mark::File(path) => {
            let own = path.strip_prefix(dir.path()).expect("in the checkout");
            own.to_str().expect("text").to_owned()
        }
        Mark::Packages(names) => names.into_iter().collect::<Vec<_>>().join(" "),
    });
    names.collect()
}

#[test]
fn an_install_is_told_by_its_managers_own_file_or_by_its_packages() {
    let a = ("node_modules/a/package.json", r#"{"version":"1.0.0"}"#);
    for own in [
        "node_modules/.package-lock.json",
        "node_modules/.pnpm/lock.yaml",
        "node_modules/.yarn-state.yml",
        "node_modules/.yarn-integrity",
    ] {
        assert_eq!(mark(&[a, (own, "")]), [own]);
    }
    // pnpm's other file holds a time, so it would tell two equal installs apart.
    let pnpm = ("node_modules/.pnpm/lock.yaml", "");
    let time = ("node_modules/.modules.yaml", "prunedAt: now");
    assert_eq!(mark(&[pnpm, time]), ["node_modules/.pnpm/lock.yaml"]);
    let scoped = ("node_modules/@s/b/package.json", r#"{"version":"2.0.0"}"#);
    let bin = ("node_modules/.bin/a", "");
    assert_eq!(mark(&[a, scoped, bin]), ["@s/b@2.0.0 a@1.0.0"]);
    let isolated = ("node_modules/.bun/c@3.0.0/x", "");
    assert_eq!(mark(&[a, isolated]), ["a@1.0.0 c@3.0.0"]);
    assert!(mark(&[]).is_empty());
}
