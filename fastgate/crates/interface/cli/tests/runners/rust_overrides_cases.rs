//! End-to-end real-Cargo integration tests for multi-workspace `FG2039`, `--filter-platform` and
//! `Cargo.lock` offline behavior, proc-macro workspace members under `build-override`, versioned
//! package table merging & bare-selector conflict refusal, and URL project selectors.

use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::recorder::{Recorder, crate_lines, opt_level};
use crate::common::{Sample, code, fixture, stderr, stdout, write};

#[test]
fn two_workspaces_allow_package_override_for_crate_in_other_workspace() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "x/Cargo.toml", "[workspace]\nmembers = ['one']\n");
    write_crate(root, "x/one", "", "#[test] fn ok() {}\n");
    write(root, "y/Cargo.toml", "[workspace]\nmembers = ['two']\n");
    write_crate(root, "y/two", "", "#[test] fn ok() {}\n");
    generate_lockfile(&root.join("x"));
    generate_lockfile(&root.join("y"));

    let targets = "\
[target.one]
runner = 'rust'
manifest = 'x/Cargo.toml'
packages = ['one']
lib = true
[target.two]
runner = 'rust'
manifest = 'y/Cargo.toml'
packages = ['two']
lib = true
";
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(format!(
            "[rust.test.profile.package.one]\nopt-level = 1\n{targets}"
        )),
    );
    let home = sample.home.path().join("home");
    let cargo = Recorder::new();

    // Running both targets passes: `one` gets opt-level 1, `two` does not fail with FG2039.
    let (doc, exit) =
        fixture::run_json(root, &home, &["run", "--json", "one", "two"], &cargo.env());
    assert_eq!(exit, 0, "{doc}");
    let lines = cargo.rustc_lines();
    let one_line = crate_lines(&lines, "one")[0];
    let two_line = crate_lines(&lines, "two")[0];
    assert_eq!(opt_level(one_line), "1", "{one_line}");
    assert_eq!(opt_level(two_line), "0", "{two_line}");

    // Running only `two` also passes because `one` exists in workspace `x`.
    let (doc2, exit2) = fixture::run_json(root, &home, &["run", "--json", "two"], &cargo.env());
    assert_eq!(exit2, 0, "{doc2}");

    // A crate in NEITHER workspace still fails with FG2039.
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(format!(
            "[rust.test.profile.package.neither]\nopt-level = 1\n{targets}"
        )),
    );
    let out3 = fixture::run(root, &home, &["run", "--json", "two"], &cargo.env());
    assert_ne!(code(&out3), 0);
    let text = format!("{}{}", stdout(&out3), stderr(&out3));
    assert!(text.contains("FG2039"), "{text}");
}

#[test]
fn platform_filtered_metadata_and_zero_cost_global_unknown_crate() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(
        root,
        "Cargo.toml",
        "[workspace]\nresolver = '3'\nmembers = ['app']\nexclude = ['dep', 'wdep']\n",
    );
    write_crate(
        root,
        "app",
        "[dependencies]\ndep = { path = '../dep' }\n\
         [target.'cfg(windows)'.dependencies]\nwdep = { path = '../wdep' }\n",
        "#[test] fn ok() { assert_eq!(dep::v(), 1); }\n",
    );
    write_crate(root, "dep", "", "pub fn v() -> u32 { 1 }\n");
    write_crate(root, "wdep", "", "pub fn w() -> u32 { 2 }\n");
    generate_lockfile(root);

    let base = "[target.app]\nrunner = 'rust'\npackages = ['app']\nlib = true\n";
    let home = sample.home.path().join("home");

    // 1) Global crate absent from Cargo.lock costs ZERO resolved metadata calls.
    write(root, "fastgate.toml", &crate::common::bounded(base));
    write(
        &home,
        "fastgate.toml",
        &format!(
            "{}\n[rust.test.profile.package.serde]\nopt-level = 1\n",
            fixture::DISK_RESERVE
        ),
    );
    let cargo1 = Recorder::new();
    let (doc1, exit1) = fixture::run_json(root, &home, &["run", "--json", "app"], &cargo1.env());
    assert_eq!(exit1, 0, "{doc1}");
    let meta1 = cargo1.read("metadata", "args");
    assert!(
        meta1.iter().all(|a| !a.contains("--all-features")),
        "missing global crate must not trigger resolved metadata: {meta1:?}"
    );

    // 2) Cross-platform crate in Cargo.lock stays known (no FG2039), and `.dependencies` passes
    //    `--filter-platform` to resolved `cargo metadata`.
    write(&home, "fastgate.toml", fixture::DISK_RESERVE);
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(format!(
            "[rust.test.profile.dependencies]\nopt-level = 1\n\
             [rust.test.profile.package.wdep]\nopt-level = 2\n{base}"
        )),
    );
    let cargo2 = Recorder::new();
    let (doc2, exit2) = fixture::run_json(root, &home, &["run", "--json", "app"], &cargo2.env());
    assert_eq!(exit2, 0, "{doc2}");
    let meta2 = cargo2.read("metadata", "args");
    assert!(
        meta2
            .iter()
            .any(|a| a.contains("--all-features") && a.contains("--filter-platform")),
        "expected --filter-platform on resolved metadata: {meta2:?}"
    );
}

#[test]
fn proc_macro_workspace_member_and_its_normal_deps_keep_build_override() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(
        root,
        "Cargo.toml",
        "[workspace]\nresolver = '3'\nmembers = ['app', 'own-m']\nexclude = ['dep', 'pmsub']\n\
         [profile.dev.build-override]\nopt-level = 3\n",
    );
    write_crate(
        root,
        "app",
        "[dependencies]\ndep = { path = '../dep' }\nown-m = { path = '../own-m' }\n",
        "#[test] fn ok() { assert_eq!(dep::v() + own_m::one!(), 2); }\n",
    );
    write_crate(
        root,
        "own-m",
        "[lib]\nproc-macro = true\n\
         [dependencies]\npmsub = { path = '../pmsub' }\n",
        "use proc_macro::TokenStream;\n#[proc_macro]\npub fn one(_: TokenStream) -> TokenStream { pmsub::tok().parse().unwrap() }\n",
    );
    write_crate(root, "dep", "", "pub fn v() -> u32 { 1 }\n");
    write_crate(
        root,
        "pmsub",
        "",
        "pub fn tok() -> &'static str { \"1\" }\n",
    );
    generate_lockfile(root);

    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(
            "[rust.test.profile]\nopt-level = 0\n\
         [rust.test.profile.dependencies]\nopt-level = 0\n\
         [target.app]\nrunner = 'rust'\npackages = ['app']\nlib = true\n",
        ),
    );
    let home = sample.home.path().join("home");
    let cargo = Recorder::new();

    let (doc, exit) = fixture::run_json(root, &home, &["run", "--json", "app"], &cargo.env());
    assert_eq!(exit, 0, "{doc}");
    let lines = cargo.rustc_lines();
    for (crate_name, expected) in [("app", "0"), ("dep", "0"), ("own_m", "3"), ("pmsub", "3")] {
        let found = crate_lines(&lines, crate_name);
        assert!(!found.is_empty(), "missing rustc line for {crate_name}");
        for line in found {
            assert_eq!(opt_level(line), expected, "{crate_name}: {line}");
        }
    }
}

#[test]
fn url_project_selector_without_crate_name_preserves_project_override() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let own_url = format!("path+file://{}/own-a#0.1.0", root.display());
    write(
        root,
        "Cargo.toml",
        &format!(
            "[workspace]\nresolver = '3'\nmembers = ['own-a', 'own-b']\n\
             [profile.dev.package.'{own_url}']\nopt-level = 2\n"
        ),
    );
    write_crate(root, "own-a", "", "#[test] fn ok() {}\n");
    write_crate(root, "own-b", "", "#[test] fn ok() {}\n");
    generate_lockfile(root);

    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(
            "[rust.test.profile]\nopt-level = 1\n\
         [target.a]\nrunner = 'rust'\npackages = ['own-a']\nlib = true\n\
         [target.b]\nrunner = 'rust'\npackages = ['own-b']\nlib = true\n",
        ),
    );
    let home = sample.home.path().join("home");
    let cargo = Recorder::new();

    let (doc, exit) = fixture::run_json(root, &home, &["run", "--json", "a", "b"], &cargo.env());
    assert_eq!(exit, 0, "{doc}");
    let lines = cargo.rustc_lines();
    for line in crate_lines(&lines, "own_a") {
        assert_eq!(opt_level(line), "2", "URL-named own-a keeps 2: {line}");
    }
    for line in crate_lines(&lines, "own_b") {
        assert_eq!(opt_level(line), "1", "unnamed own-b gets 1: {line}");
    }
}
