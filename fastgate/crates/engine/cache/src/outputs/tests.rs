use super::*;
use crate::globs::tests::globs;
use std::fs;

/// A checkout with a project in its folder `app`.
struct Checkout(tempfile::TempDir);

impl Checkout {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        fs::create_dir_all(dir.path().join("app/src")).expect("the project");
        Self(dir)
    }

    fn top(&self) -> PathBuf {
        fastgate_base::path::canonical(self.0.path()).expect("resolved")
    }

    fn outputs(&self, roots: &[&str], exclude: &[&str], made: &[&str]) -> Outputs {
        let top = self.top();
        let roots: Vec<_> = roots.iter().map(|root| top.join(root)).collect();
        let exclude = fastgate_workspace::config::FastIgnore::parse(
            [(".fastignore".into(), exclude.join("\n"))].into(),
        )
        .unwrap();
        Outputs::new(&top, Path::new("app"), &roots, &exclude, &globs(made)).expect("an answer")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        fs::write(path, text).expect("written");
    }
}

fn at(path: &str) -> &Path {
    Path::new(path)
}

#[test]
fn a_root_the_tool_names_is_an_output_before_it_exists_and_after() {
    let checkout = Checkout::new();
    let outputs = checkout.outputs(&["app/target", "app/objects"], &[], &[]);
    let top = checkout.top();
    assert!(!top.join("app/target").exists());
    for path in [
        "app/target",
        "app/target/debug/deps/app-0a1b",
        "app/objects/x",
    ] {
        assert_eq!(outputs.ignored(at(path)), Some(Proof::Tool), "{path}");
        assert_eq!(outputs.untracked(at(path)), Some(Proof::Tool), "{path}");
    }
    assert!(outputs.prune(&top.join("app/target")));
    checkout.write("app/target/debug/app", "program");
    assert!(outputs.prune(&top.join("app/target/debug")));
    assert_eq!(outputs.ignored(at("app/targets/x")), None);
    assert_eq!(outputs.untracked(at("app/src/target.rs")), None);
}

#[test]
fn a_root_through_a_link_or_elsewhere_is_placed_where_it_leads() {
    let checkout = Checkout::new();
    let home = tempfile::tempdir().expect("a home");
    let home = fastgate_base::path::canonical(home.path()).expect("resolved");
    let top = checkout.top();
    let roots = [home.join("cache/go-build"), top.join("app/./out/x")];
    let outputs = Outputs::new(&top, at("app"), &roots, &Default::default(), &[]).expect("answer");
    assert!(outputs.prune(&home.join("cache/go-build/00")));
    assert!(!outputs.prune(&home.join("cache")));
    assert_eq!(outputs.ignored(at("app/out/x/y")), Some(Proof::Tool));
}

#[test]
fn a_root_that_holds_the_project_takes_nothing_out() {
    let checkout = Checkout::new();
    for root in ["", "app"] {
        let outputs = checkout.outputs(&[root], &[], &[]);
        assert_eq!(outputs.ignored(at("app/src/lib.rs")), None, "{root:?}");
    }
}

#[test]
fn a_folder_with_a_cache_tag_is_an_output_and_one_without_its_signature_is_not() {
    let checkout = Checkout::new();
    checkout.write(
        "app/out/CACHEDIR.TAG",
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    );
    checkout.write("app/odd/CACHEDIR.TAG", "not a tag");
    let outputs = checkout.outputs(&[], &[], &[]);
    let top = checkout.top();
    assert!(tagged(&top.join("app/out")));
    assert!(!outputs.prune(&top.join("app/out")), "prune opens no file");
    assert_eq!(
        outputs.ignored(at("app/out/x")),
        None,
        "a name proves no tag"
    );
    assert_eq!(outputs.untracked(at("app/out/deep/x")), Some(Proof::Tagged));
    assert!(!tagged(&top.join("app/odd")));
    assert_eq!(outputs.untracked(at("app/odd/x")), None);
}

#[test]
fn a_cache_name_and_a_made_glob_are_outputs_where_git_ignores_them_and_an_excluded_name_anywhere() {
    let checkout = Checkout::new();
    let outputs = checkout.outputs(&[], &["reports"], &["gen/**"]);
    for (path, proof) in [
        ("app/.pytest_cache/v/x", Proof::Cache),
        ("app/src/__pycache__/x.pyc", Proof::Cache),
        ("app/reports/x.json", Proof::Excluded),
        ("app/gen/schema.rs", Proof::Made),
    ] {
        assert_eq!(outputs.ignored(at(path)), Some(proof), "{path}");
        let excluded = proof == Proof::Excluded;
        let untracked = outputs.untracked(at(path));
        assert_eq!(
            untracked,
            excluded.then_some(proof),
            "{path} where Git would add it"
        );
    }
    let cache = checkout.top().join("app/.pytest_cache");
    assert!(
        !outputs.prune(&cache),
        "a folder that may hold a file Git lists"
    );
    assert!(outputs.prune_ignored(&cache));
    assert!(outputs.prune(&checkout.top().join("app/reports")));
    assert_eq!(
        outputs.ignored(at("gen/schema.rs")),
        None,
        "made globs begin at the project"
    );
}

#[test]
fn a_plain_ignored_folder_is_no_output() {
    let checkout = Checkout::new();
    checkout.write("app/build/app", "program");
    checkout.write("app/target/.rustc_info.json", "{}");
    let outputs = checkout.outputs(&[], &[], &[]);
    let top = checkout.top();
    for folder in ["app/build", "app/target", "app/bin", "app/obj"] {
        assert!(!outputs.prune_ignored(&top.join(folder)), "{folder}");
        let file = Path::new(folder).join("x");
        assert_eq!(outputs.ignored(&file), None, "{folder}");
        assert_eq!(outputs.untracked(&file), None, "{folder}");
    }
}

/// Each README language's runner and its usual helpers, with the cache folders they write inside a
/// project, and the proof each gets. A tool's root counts wherever it lies; a name of the shared
/// list and a .NET build's folders count only where Git ignores them, because each is also a name
/// a person may give a source folder.
#[test]
fn every_runners_cache_folders_are_outputs_by_a_fact_of_their_tool_or_the_list() {
    let checkout = Checkout::new();
    let home = tempfile::tempdir().expect("a home");
    let home = fastgate_base::path::canonical(home.path()).expect("resolved");
    let top = checkout.top();
    // Rust's target folder; Go's GOCACHE and GOTMPDIR, CMake's builds and Jest's cache folder,
    // which fastgate places in its home.
    let shares = ["go", "go-tmp", "cmake", "jest"].map(|share| home.join(share));
    let mut roots = vec![top.join("app/target")];
    roots.extend(shares.iter().cloned());
    let exclude = Default::default();
    let dotnet = ["**/[Bb]in", "**/[Oo]bj", "**/artifacts", "**/TestResults"];
    let outputs =
        Outputs::new(&top, at("app"), &roots, &exclude, &globs(&dotnet)).expect("an answer");
    for share in &shares {
        assert!(outputs.prune(&share.join("00/file")), "{share:?}");
    }
    let table: [(&str, Option<Proof>, Option<Proof>); 25] = [
        ("target/debug", Some(Proof::Tool), Some(Proof::Tool)),
        ("node_modules/.cache", Some(Proof::Cache), None),
        (".vite", Some(Proof::Cache), None),
        ("node_modules/.vite-temp", Some(Proof::Cache), None),
        ("node_modules/.vitest", Some(Proof::Cache), None),
        (".turbo", Some(Proof::Cache), None),
        (".nx", Some(Proof::Cache), None),
        (".parcel-cache", Some(Proof::Cache), None),
        (".nyc_output", Some(Proof::Cache), None),
        ("coverage", Some(Proof::Cache), None),
        ("test-results", Some(Proof::Cache), None),
        ("playwright-report", Some(Proof::Cache), None),
        (".pytest_cache", Some(Proof::Cache), None),
        ("pkg/__pycache__", Some(Proof::Cache), None),
        (".mypy_cache", Some(Proof::Cache), None),
        (".ruff_cache", Some(Proof::Cache), None),
        (".tox", Some(Proof::Cache), None),
        (".nox", Some(Proof::Cache), None),
        (".hypothesis", Some(Proof::Cache), None),
        (".benchmarks", Some(Proof::Cache), None),
        ("htmlcov", Some(Proof::Cache), None),
        ("src/App/bin", Some(Proof::Made), None),
        ("src/App/obj", Some(Proof::Made), None),
        ("artifacts", Some(Proof::Made), None),
        ("tests/App.Tests/TestResults", Some(Proof::Made), None),
    ];
    for (folder, ignored, added) in table {
        let file = format!("app/{folder}/file");
        assert_eq!(
            outputs.ignored(at(&file)),
            ignored,
            "{folder}, ignored by Git"
        );
        assert_eq!(
            outputs.untracked(at(&file)),
            added,
            "{folder}, a file Git would add"
        );
    }
}
