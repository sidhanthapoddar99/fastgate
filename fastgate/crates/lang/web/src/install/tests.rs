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

/// Node skips a byte-order mark, and only the test tool itself needs a manifest that reads.
#[test]
fn a_manifest_with_a_mark_gives_its_version_and_a_broken_package_its_digest() {
    let odd = "node_modules/odd/package.json";
    let marked = "\u{feff}{\"version\":\"4.0.0\",\"bin\":\"a\"}";
    assert_eq!(mark(&[(odd, marked)]), ["odd@4.0.0"]);
    let seen =
        ["{ broken", "{ broken too", "{}", r#"{"version":1}"#].map(|text| mark(&[(odd, text)]));
    for (at, one) in seen.iter().enumerate() {
        assert!(
            one[0].starts_with("odd#") && !seen[..at].contains(one),
            "{one:?}"
        );
    }
    let tool_of = checkout(&[("node_modules/vitest/package.json", marked)]);
    let found = tool(tool_of.path(), tool_of.path(), "vitest", 3).expect("the tool");
    assert_eq!(found.version, "4.0.0");
}

#[test]
fn packages_above_the_checkout_count_unless_they_are_the_same_install() {
    let lock = "node_modules/.package-lock.json";
    let found = |above: &str, own: Option<&str>| {
        let slot = format!(".worktrees/slot/{lock}");
        let mut files = vec![(lock, above), (".worktrees/slot/package.json", "{}")];
        files.extend(own.map(|own| (slot.as_str(), own)));
        let dir = checkout(&files);
        let root = dir.path().join(".worktrees/slot");
        std::fs::write(root.join(".git"), "gitdir: elsewhere").expect("a worktree");
        marks(&root, &root).expect("marks").len()
    };
    assert_eq!(found("one", None), 1);
    assert_eq!(found("one", Some("two")), 2);
    assert_eq!(found("one", Some("one")), 1);
}
