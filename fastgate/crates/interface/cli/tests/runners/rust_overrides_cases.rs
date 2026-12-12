//! End-to-end real-Cargo integration tests for multi-workspace `FG2039`, `--filter-platform` and
//! `Cargo.lock` offline behavior, proc-macro workspace members under `build-override`, versioned
//! package table merging & bare-selector conflict refusal, and URL project selectors.

use crate::common::{Sample, code, fixture, stderr, stdout};
use std::fs;
use std::path::{Path, PathBuf};

fn write(root: &Path, name: &str, text: &str) {
    let file = root.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn recording_shim(tools: &Path) -> String {
    let path = tools.display();
    fixture::cargo_shim(
        tools,
        &format!(
            r#"
if [ "$1" = metadata ]; then
    capture=$(mktemp -d '{path}'/meta.XXXXXX) || exit 1
    printf '%s\n' "$*" > "$capture/args"
fi
if [ "$1" = test ]; then
    nr=
    for arg in "$@"; do
        if [ "$arg" = --no-run ]; then nr=1; fi
    done
    if [ -n "$nr" ]; then
        capture=$(mktemp -d '{path}'/build.XXXXXX) || exit 1
        printf '%s\n' "$*" > "$capture/args"
        "$real" "$@" -v > "$capture/stdout" 2> "$capture/stderr"
        status=$?
        cat "$capture/stdout"
        cat "$capture/stderr" >&2
        exit "$status"
    fi
fi
"#
        ),
    )
}

fn dirs_with_prefix(root: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .unwrap()
        .filter_map(|e| {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().into_owned();
            (name.starts_with(prefix) && e.file_type().unwrap().is_dir()).then(|| e.path())
        })
        .collect();
    dirs.sort();
    dirs
}

fn all_rustc_lines(tools: &Path) -> Vec<String> {
    dirs_with_prefix(tools, "build.")
        .into_iter()
        .flat_map(|dir| {
            fs::read_to_string(dir.join("stderr"))
                .unwrap()
                .lines()
                .filter(|l| l.contains("--crate-name "))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn opt_level(line: &str) -> &str {
    line.split("-C opt-level=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .unwrap_or("0")
}

fn gen_lock(dir: &Path) {
    let out = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn two_workspaces_allow_package_override_for_crate_in_other_workspace() {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "x/Cargo.toml", "[workspace]\nmembers = ['one']\n");
    write(
        root,
        "x/one/Cargo.toml",
        "[package]\nname = 'one'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(root, "x/one/src/lib.rs", "#[test] fn ok() {}\n");
    write(root, "y/Cargo.toml", "[workspace]\nmembers = ['two']\n");
    write(
        root,
        "y/two/Cargo.toml",
        "[package]\nname = 'two'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(root, "y/two/src/lib.rs", "#[test] fn ok() {}\n");
    gen_lock(&root.join("x"));
    gen_lock(&root.join("y"));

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
        &format!("[rust.test.profile.package.one]\nopt-level = 1\n{targets}"),
    );
    let home = sample.home.path().join("home");
    fixture::configure_home(&home);
    let tools = tempfile::tempdir().unwrap();
    let path = recording_shim(tools.path());

    // Running both targets passes: `one` gets opt-level 1, `two` does not fail with FG2039.
    let out = fixture::run(
        root,
        &home,
        &["run", "--json", "one", "two"],
        &[("PATH", &path)],
    );
    assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
    let lines = all_rustc_lines(tools.path());
    let one_line = lines
        .iter()
        .find(|l| l.contains("--crate-name one "))
        .unwrap();
    let two_line = lines
        .iter()
        .find(|l| l.contains("--crate-name two "))
        .unwrap();
    assert_eq!(opt_level(one_line), "1", "{one_line}");
    assert_eq!(opt_level(two_line), "0", "{two_line}");

    // Running only `two` also passes because `one` exists in workspace `x`.
    let out2 = fixture::run(root, &home, &["run", "--json", "two"], &[("PATH", &path)]);
    assert_eq!(code(&out2), 0, "{}\n{}", stdout(&out2), stderr(&out2));

    // A crate in NEITHER workspace still fails with FG2039.
    write(
        root,
        "fastgate.toml",
        &format!("[rust.test.profile.package.neither]\nopt-level = 1\n{targets}"),
    );
    let out3 = fixture::run(root, &home, &["run", "--json", "two"], &[("PATH", &path)]);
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
    write(
        root,
        "app/Cargo.toml",
        "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\n\
         [dependencies]\ndep = { path = '../dep' }\n\
         [target.'cfg(windows)'.dependencies]\nwdep = { path = '../wdep' }\n",
    );
    write(
        root,
        "app/src/lib.rs",
        "#[test] fn ok() { assert_eq!(dep::v(), 1); }\n",
    );
    write(
        root,
        "dep/Cargo.toml",
        "[package]\nname = 'dep'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(root, "dep/src/lib.rs", "pub fn v() -> u32 { 1 }\n");
    write(
        root,
        "wdep/Cargo.toml",
        "[package]\nname = 'wdep'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(root, "wdep/src/lib.rs", "pub fn w() -> u32 { 2 }\n");
    gen_lock(root);

    let base = "[target.app]\nrunner = 'rust'\npackages = ['app']\nlib = true\n";
    let home = sample.home.path().join("home");
    fixture::configure_home(&home);

    // 1) Global crate absent from Cargo.lock costs ZERO resolved metadata calls.
    write(root, "fastgate.toml", base);
    write(
        &home,
        "fastgate.toml",
        &format!(
            "{}\n[rust.test.profile.package.serde]\nopt-level = 1\n",
            fixture::DISK_RESERVE
        ),
    );
    let tools1 = tempfile::tempdir().unwrap();
    let path1 = recording_shim(tools1.path());
    let out1 = fixture::run(root, &home, &["run", "--json", "app"], &[("PATH", &path1)]);
    assert_eq!(code(&out1), 0, "{}\n{}", stdout(&out1), stderr(&out1));
    let meta1: Vec<String> = dirs_with_prefix(tools1.path(), "meta.")
        .into_iter()
        .map(|d| fs::read_to_string(d.join("args")).unwrap())
        .collect();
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
        &format!(
            "[rust.test.profile.dependencies]\nopt-level = 1\n\
             [rust.test.profile.package.wdep]\nopt-level = 2\n{base}"
        ),
    );
    let tools2 = tempfile::tempdir().unwrap();
    let path2 = recording_shim(tools2.path());
    let out2 = fixture::run(root, &home, &["run", "--json", "app"], &[("PATH", &path2)]);
    assert_eq!(code(&out2), 0, "{}\n{}", stdout(&out2), stderr(&out2));
    let meta2: Vec<String> = dirs_with_prefix(tools2.path(), "meta.")
        .into_iter()
        .map(|d| fs::read_to_string(d.join("args")).unwrap())
        .collect();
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
    write(
        root,
        "app/Cargo.toml",
        "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\n\
         [dependencies]\ndep = { path = '../dep' }\nown-m = { path = '../own-m' }\n",
    );
    write(
        root,
        "app/src/lib.rs",
        "#[test] fn ok() { assert_eq!(dep::v() + own_m::one!(), 2); }\n",
    );
    write(
        root,
        "own-m/Cargo.toml",
        "[package]\nname = 'own-m'\nversion = '0.1.0'\nedition = '2024'\n\
         [lib]\nproc-macro = true\n\
         [dependencies]\npmsub = { path = '../pmsub' }\n",
    );
    write(
        root,
        "own-m/src/lib.rs",
        "use proc_macro::TokenStream;\n#[proc_macro]\npub fn one(_: TokenStream) -> TokenStream { pmsub::tok().parse().unwrap() }\n",
    );
    write(
        root,
        "dep/Cargo.toml",
        "[package]\nname = 'dep'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(root, "dep/src/lib.rs", "pub fn v() -> u32 { 1 }\n");
    write(
        root,
        "pmsub/Cargo.toml",
        "[package]\nname = 'pmsub'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(
        root,
        "pmsub/src/lib.rs",
        "pub fn tok() -> &'static str { \"1\" }\n",
    );
    gen_lock(root);

    write(
        root,
        "fastgate.toml",
        "[rust.test.profile]\nopt-level = 0\n\
         [rust.test.profile.dependencies]\nopt-level = 0\n\
         [target.app]\nrunner = 'rust'\npackages = ['app']\nlib = true\n",
    );
    let home = sample.home.path().join("home");
    fixture::configure_home(&home);
    let tools = tempfile::tempdir().unwrap();
    let path = recording_shim(tools.path());

    let out = fixture::run(root, &home, &["run", "--json", "app"], &[("PATH", &path)]);
    assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
    let lines = all_rustc_lines(tools.path());
    for (crate_name, expected) in [("app", "0"), ("dep", "0"), ("own_m", "3"), ("pmsub", "3")] {
        let found: Vec<&String> = lines
            .iter()
            .filter(|l| l.contains(&format!("--crate-name {crate_name} ")))
            .collect();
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
    write(
        root,
        "own-a/Cargo.toml",
        "[package]\nname = 'own-a'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(root, "own-a/src/lib.rs", "#[test] fn ok() {}\n");
    write(
        root,
        "own-b/Cargo.toml",
        "[package]\nname = 'own-b'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(root, "own-b/src/lib.rs", "#[test] fn ok() {}\n");
    gen_lock(root);

    write(
        root,
        "fastgate.toml",
        "[rust.test.profile]\nopt-level = 1\n\
         [target.a]\nrunner = 'rust'\npackages = ['own-a']\nlib = true\n\
         [target.b]\nrunner = 'rust'\npackages = ['own-b']\nlib = true\n",
    );
    let home = sample.home.path().join("home");
    fixture::configure_home(&home);
    let tools = tempfile::tempdir().unwrap();
    let path = recording_shim(tools.path());

    let out = fixture::run(
        root,
        &home,
        &["run", "--json", "a", "b"],
        &[("PATH", &path)],
    );
    assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
    let lines = all_rustc_lines(tools.path());
    for line in lines.iter().filter(|l| l.contains("--crate-name own_a ")) {
        assert_eq!(opt_level(line), "2", "URL-named own-a keeps 2: {line}");
    }
    for line in lines.iter().filter(|l| l.contains("--crate-name own_b ")) {
        assert_eq!(opt_level(line), "1", "unnamed own-b gets 1: {line}");
    }
}
