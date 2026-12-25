use super::*;
use fastgate_workspace::config::keys::target::RunIgnored;
use fastgate_workspace::config::{DEFAULT_TIMEOUT, RustBuild, RustGroup, RustTargets, RustTest};
use std::fs;

/// A virtual workspace of `a`, `b` and `shared`, where `a` depends on `shared` by path.
struct Workspace(tempfile::TempDir);

const LOCK: &str = "version = 4\n\n[[package]]\nname = 'a'\nversion = '0.1.0'\n\n\
[[package]]\nname = 'b'\nversion = '0.1.0'\n\n[[package]]\nname = 'shared'\nversion = '0.1.0'\n\n\
[[package]]\nname = 'serde'\nversion = '1.0.0'\n\
source = 'registry+https://github.com/rust-lang/crates.io-index'\n";

impl Workspace {
    fn new() -> Self {
        let workspace = Self(tempfile::tempdir().unwrap());
        workspace.write(
            "Cargo.toml",
            "[workspace]\nmembers = ['a', 'b', 'shared']\n",
        );
        workspace.write("Cargo.lock", LOCK);
        for name in ["a", "b", "shared"] {
            workspace.write(&format!("{name}/Cargo.toml"), "[package]\n");
        }
        workspace
    }

    fn root(&self) -> PathBuf {
        canonical(self.0.path()).unwrap()
    }

    fn write(&self, name: &str, body: &str) {
        let path = self.0.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    /// Writes an empty program at `name` that the system can start.
    fn program(&self, name: &str) {
        self.write(name, "");
        #[cfg(unix)]
        self.mode(name, 0o755);
    }

    /// Sets the permission bits of the file `name`.
    #[cfg(unix)]
    fn mode(&self, name: &str, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.0.path().join(name);
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// What `cargo metadata --no-deps` says of the workspace, with `extra` path dependencies of
    /// `a` as `(name, folder)`.
    fn metadata(&self, extra: &[(&str, &str)]) -> String {
        let root = self.root();
        let package = |name: &str, deps: Vec<(String, PathBuf)>| {
            let folder = root.join(name);
            let deps: Vec<_> = deps
                .into_iter()
                .map(|(name, path)| serde_json::json!({"name": name, "path": path}))
                .chain([serde_json::json!({"name": "serde", "path": null})])
                .collect();
            serde_json::json!({
                "id": format!("path+file://{}#{name}@0.1.0", root.join(name).display()),
                "name": name, "version": "0.1.0", "source": null,
                "manifest_path": root.join(name).join("Cargo.toml"),
                "dependencies": deps,
                "targets": [
                    {"name": name, "kind": ["lib"], "src_path": folder.join("src/lib.rs")},
                    {"name": "build-script-build", "kind": ["custom-build"],
                     "src_path": folder.join("build.rs")},
                ],
            })
        };
        let mut a_deps = vec![("shared".to_owned(), root.join("shared"))];
        a_deps.extend(extra.iter().map(|(n, p)| ((*n).to_owned(), root.join(p))));
        let packages = vec![
            package("a", a_deps),
            package("b", Vec::new()),
            package("shared", Vec::new()),
        ];
        let ids: Vec<_> = packages.iter().map(|p| p["id"].clone()).collect();
        serde_json::json!({
            "workspace_root": root, "workspace_members": ids,
            "target_directory": root.join("products"),
            "build_directory": root.join("intermediate"),
            "workspace_default_members": ids, "packages": packages, "resolve": null,
        })
        .to_string()
    }

    /// What Cargo's full graph says beside `metadata`: also each package two folders down, such as
    /// `vendor/leaf`, which a path dependency or a patch brings in from outside the workspace.
    fn graph(&self, metadata: &str) -> String {
        let mut graph: serde_json::Value = serde_json::from_str(metadata).unwrap();
        let root = self.root();
        for folder in fs::read_dir(&root).unwrap().flatten() {
            for inner in fs::read_dir(folder.path()).into_iter().flatten().flatten() {
                let Ok(manifest) = fs::read_to_string(inner.path().join("Cargo.toml")) else {
                    continue;
                };
                let name = manifest.split('\'').nth(1).unwrap_or_default();
                let package = serde_json::json!({
                    "id": format!("path+file://{}#{name}@0.1.0", inner.path().display()),
                    "name": name, "version": "0.1.0", "source": null,
                    "manifest_path": inner.path().join("Cargo.toml"),
                    "dependencies": [], "targets": [],
                });
                graph["packages"].as_array_mut().unwrap().push(package);
            }
        }
        graph.to_string()
    }

    fn inputs(
        &self,
        packages: &[&str],
        extra: &[(&str, &str)],
        env: &[(&str, &str)],
    ) -> Result<(PassInputs, Vec<ToolQuery>), String> {
        self.inputs_of(&rust(packages), extra, env)
    }

    fn inputs_of(
        &self,
        run: &Run,
        extra: &[(&str, &str)],
        env: &[(&str, &str)],
    ) -> Result<(PassInputs, Vec<ToolQuery>), String> {
        let metadata = self.metadata(extra);
        let graph = self.graph(&metadata);
        let asked = std::sync::Mutex::new(Vec::new());
        // A home inside the fixture, so the account's own Cargo config never joins a test.
        let home = self.root().join("home").display().to_string();
        let env = [("HOME", home.as_str())]
            .iter()
            .chain(env)
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        let found = inputs(&self.root(), run, &env, &|query| {
            asked.lock().unwrap().push(query.clone());
            let full = query.args.iter().any(|arg| arg == "--all-features");
            Ok(if query.program == "cargo" && query.args[0] == "metadata" {
                if full {
                    graph.clone()
                } else {
                    metadata.clone()
                }
            } else {
                format!("{} 1.100.1 (fixture)\n", query.program)
            })
        })?;
        // Cargo's description of the workspace first: the tools are asked side by side.
        let mut asked = asked.into_inner().unwrap();
        asked.sort_by_key(|query| query.args[0] != "metadata");
        Ok((found, asked))
    }

    fn relative(&self, folders: &[PathBuf]) -> Vec<String> {
        let root = self.root();
        folders
            .iter()
            .map(|f| f.strip_prefix(&root).unwrap().display().to_string())
            .collect()
    }
}

fn rust(packages: &[&str]) -> Run {
    Run {
        skips: Vec::new(),
        database: None,
        resources: Vec::new(),
        requests: Default::default(),
        connections_per_case: None,
        resource_env: Default::default(),
        kind: RunKind::Rust(RustTest {
            build: RustBuild {
                manifest: "Cargo.toml".into(),
                manifest_declared: "Cargo.toml".into(),
                packages: packages.iter().map(|p| (*p).to_owned()).collect(),
                features: Vec::new(),
                target_dir: None,
                profile: None,
                settings: Default::default(),
                targets: RustTargets::default(),
                group: None,
            },
            doc_only: false,
            case_wrap: Vec::new(),
            filter: None,
            case_prefixes: Vec::new(),
            names: Default::default(),
            flags: Vec::new(),
            run_ignored: RunIgnored::Default,
            parallel: true,
            data_readers: None,
        }),
        cwd: None,
        wrap: Vec::new(),
        env: BTreeMap::new(),
        budget: None,
        needs: Vec::new(),
        timeout: DEFAULT_TIMEOUT,
        settings: Default::default(),
        strict_profile_packages: Default::default(),
        explicit_profile_debug: false,
        rust_manifests: Default::default(),
    }
}

/// An old rustup installs a toolchain it does not have for any question, so none is asked.
#[cfg(unix)]
#[test]
fn a_toolchain_that_is_not_installed_is_asked_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let workspace = Workspace::new();
    let (root, bin) = (workspace.root(), workspace.root().join("bin"));
    fs::create_dir(&bin).unwrap();
    for name in ["rustup", "cargo", "rustc"] {
        fs::write(bin.join(name), "#!/bin/sh\n").unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let home = root.join("home").display().to_string();
    let bin = bin.display().to_string();
    let env = [
        ("HOME", home.as_str()),
        ("PATH", &bin),
        ("RUSTUP_TOOLCHAIN", "9.9.9"),
    ];
    let env = env.map(|(name, value)| (name.to_owned(), value.to_owned()));
    let ask = |query: &ToolQuery| panic!("asked `{} {}`", query.program, query.args.join(" "));
    let why = inputs(&root, &rust(&["a"]), &env.into(), &ask).unwrap_err();
    assert!(why.contains("no toolchain installed"), "{why}");
}

#[test]
fn a_package_keys_its_own_folder_and_its_local_dependencies_only() {
    let workspace = Workspace::new();
    let (found, asked) = workspace.inputs(&["a"], &[], &[]).unwrap();
    assert_eq!(workspace.relative(&found.folders), ["a", "shared"]);
    let root = workspace.root();
    assert_eq!(
        found.build_outputs,
        [root.join("products"), root.join("intermediate")]
    );
    // The finished programs in `products` count for a target that sees every file.
    let marked = found.build_mark.map(|(folder, _)| folder);
    assert_eq!(marked, Some(root.join("intermediate")));
    assert!(found.files.contains(&root.join("Cargo.toml")));
    assert!(found.files.contains(&root.join("Cargo.lock")));
    let names: Vec<_> = found.facts.iter().map(Fact::name).collect();
    assert_eq!(names[..3], ["cargo", "rustc", "build targets"]);
    assert_eq!(
        found.facts[2].value(),
        "a a lib\na build-script-build custom-build\n\
         shared build-script-build custom-build\nshared shared lib"
    );
    // The folders above a checkout are others in each worktree, so nothing names them.
    let above = root.parent().unwrap().to_string_lossy().into_owned();
    let names_above = |fact: &Fact| {
        fact.value()
            .replace(&*root.to_string_lossy(), "")
            .contains(&above)
    };
    assert!(!found.facts.iter().any(names_above));
    assert!(asked[0].args.contains(&"--no-deps".to_owned()), "{asked:?}");
    assert!(asked[0].args.contains(&"--offline".to_owned()), "{asked:?}");
}

/// A target built in its group's one call reads every manifest that call reaches, because each
/// sets features Cargo turns on for the whole call, and the group's build targets, which decide
/// what the call's kind flags select.
#[test]
fn a_grouped_target_reads_every_manifest_of_its_groups_call() {
    let workspace = Workspace::new();
    let root = workspace.root();
    let (alone, _) = workspace.inputs(&["b"], &[], &[]).unwrap();
    let mut run = rust(&["b"]);
    if let RunKind::Rust(test) = &mut run.kind {
        test.build.group = Some(Box::new(RustGroup {
            members: vec!["a".into(), "b".into()],
            packages: vec!["a".into(), "b".into()],
            features: Vec::new(),
            targets: RustTargets::default(),
            shares: Vec::new(),
            guests: Vec::new(),
            build_settings: Default::default(),
            only_held: false,
            guest: false,
        }));
    }
    let (grouped, _) = workspace.inputs_of(&run, &[], &[]).unwrap();
    assert_eq!(
        workspace.relative(&grouped.folders),
        ["b"],
        "its own folder alone"
    );
    for name in ["a", "b", "shared"] {
        let manifest = root.join(name).join("Cargo.toml");
        assert!(grouped.files.contains(&manifest), "{name}: {grouped:?}");
    }
    assert!(
        alone.files.contains(&root.join("a/Cargo.toml")),
        "Cargo resolves all workspace manifests even for a single package: {alone:?}"
    );
    let targets = grouped
        .facts
        .iter()
        .find(|fact| fact.name() == "group targets")
        .map(Fact::value);
    assert_eq!(targets, Some("a a lib\nb b lib"));
    assert!(
        alone
            .facts
            .iter()
            .all(|fact| fact.name() != "group targets")
    );
}

#[test]
fn the_workspace_with_no_packages_named_keys_every_default_member() {
    let workspace = Workspace::new();
    let (found, _) = workspace.inputs(&[], &[], &[]).unwrap();
    assert_eq!(workspace.relative(&found.folders), ["a", "b", "shared"]);
}

#[test]
fn a_spec_that_is_not_one_exact_member_name_keys_every_member() {
    let workspace = Workspace::new();
    let (found, _) = workspace.inputs(&["a@0.1.0"], &[], &[]).unwrap();
    assert_eq!(workspace.relative(&found.folders), ["a", "b", "shared"]);
}

#[test]
fn an_existing_toolchain_file_is_read_whole() {
    let workspace = Workspace::new();
    workspace.write("rust-toolchain.toml", "[toolchain]\nchannel = '1.100.1'\n");
    let (found, _) = workspace.inputs(&["a"], &[], &[]).unwrap();
    assert!(
        found
            .files
            .contains(&workspace.root().join("rust-toolchain.toml"))
    );
}

/// A worktree inside its own repo has the repo's file above it, which Rustup never reads.
#[test]
fn only_the_nearest_toolchain_file_is_read() {
    let workspace = Workspace::new();
    let (inner, outer) = ("a/rust-toolchain", "rust-toolchain.toml");
    workspace.write(inner, "1.100.1");
    workspace.write(outer, "[toolchain]\nchannel = '1.100.1'\n");
    let mut found = Found::default();
    let env = BTreeMap::from([("CARGO_HOME".into(), "/none".into())]);
    settings(&workspace.root().join("a"), &env, &mut found).unwrap();
    assert!(found.files.contains(&workspace.root().join(inner)));
    assert!(!found.files.contains(&workspace.root().join(outer)));
}

#[test]
fn the_compiler_the_environment_names_is_the_one_asked() {
    let workspace = Workspace::new();
    let (_, asked) = workspace
        .inputs(&["a"], &[], &[("RUSTC", "/opt/rust/bin/rustc")])
        .unwrap();
    assert!(
        asked
            .iter()
            .any(|q| q.program == "/opt/rust/bin/rustc" && q.args == ["-vV"])
    );
}

#[test]
fn a_local_package_outside_the_workspace_is_keyed_when_it_reaches_no_other() {
    let workspace = Workspace::new();
    workspace.write("vendor/leaf/Cargo.toml", "[package]\nname = 'leaf'\n");
    workspace.write(
        "Cargo.lock",
        &format!("{LOCK}\n[[package]]\nname = 'leaf'\nversion = '0.1.0'\n"),
    );
    let inputs = || {
        let (found, _) = workspace
            .inputs(&["a"], &[("leaf", "vendor/leaf")], &[])
            .unwrap();
        found
    };
    let found = inputs();
    assert_eq!(
        workspace.relative(&found.folders),
        ["a", "shared", "vendor/leaf"]
    );
    // Cargo finds a build script by its name, so its appearance counts even when Git ignores it.
    workspace.write("vendor/leaf/build.rs", "fn main() {}\n");
    assert_ne!(inputs().facts, found.facts);
}

#[test]
fn doctests_ask_for_the_full_graph_only_for_a_package_outside_the_workspace() {
    let workspace = Workspace::new();
    let full = |extra: &[(&str, &str)]| {
        let (_, asked) = workspace.inputs(&["a"], extra, &[]).unwrap();
        let full = |query: &ToolQuery| query.args.iter().any(|arg| arg == "--all-features");
        asked.iter().filter(|query| full(query)).count()
    };
    assert_eq!(full(&[]), 0);
    workspace.write("vendor/leaf/Cargo.toml", "[package]\nname = 'leaf'\n");
    workspace.write(
        "Cargo.lock",
        &format!("{LOCK}\n[[package]]\nname = 'leaf'\nversion = '0.1.0'\n"),
    );
    assert_eq!(full(&[("leaf", "vendor/leaf")]), 1);
    // A package outside the checkout cannot contribute a reusable input folder.
    // Keep the diagnostic without issuing a second full Cargo query.
    let far = tempfile::tempdir().unwrap();
    fs::write(far.path().join("Cargo.toml"), "[package]\nname = 'far'\n").unwrap();
    workspace.write(
        "Cargo.lock",
        &format!("{LOCK}\n[[package]]\nname = 'far'\nversion = '0.1.0'\n"),
    );
    let far = far.path().display().to_string();
    let (inputs, asked) = workspace.inputs(&["a"], &[("far", &far)], &[]).unwrap();
    assert!(
        !asked
            .iter()
            .any(|q| q.args.iter().any(|arg| arg == "--all-features")),
        "{asked:?}"
    );
    let notice = inputs.warning.expect("unlisted doctest package");
    assert!(
        notice.contains(&far) && notice.contains("Cargo.toml:1"),
        "{notice}"
    );
    assert!(inputs.files.iter().any(|file| file.ends_with("Cargo.lock")));
}

#[test]
fn a_reads_table_changes_no_input_and_asks_cargo_nothing_more() {
    let workspace = Workspace::new();
    workspace.write("vendor/leaf/Cargo.toml", "[package]\nname = 'leaf'\n");
    let outside = format!("{LOCK}\n[[package]]\nname = 'leaf'\nversion = '0.1.0'\n");
    let look = |lock: &str, extra: &[(&str, &str)]| {
        workspace.write("Cargo.lock", lock);
        let (found, mut asked) = workspace.inputs(&["a"], extra, &[]).unwrap();
        asked.sort();
        (found, asked)
    };
    let looks = || (look(LOCK, &[]), look(&outside, &[("leaf", "vendor/leaf")]));
    let without = looks();
    workspace.write(".fastgate/reads.toml", "[rust]\n'*' = ['docs/**']\n");
    assert_eq!(looks(), without);
}

#[test]
fn a_nested_project_can_still_key_a_sibling_package_in_its_checkout() {
    let workspace = Workspace::new();
    let top = workspace.root();
    fs::create_dir(top.join(".git")).unwrap();
    let nested = top.join("a");
    let folders = BTreeSet::from([nested.clone(), top.join("shared")]);
    assert!(keyable_folders(&nested, &folders));
    fs::create_dir(nested.join(".git")).unwrap();
    assert!(!keyable_folders(&nested, &folders));
}

#[test]
fn a_local_package_outside_the_workspace_that_reaches_another_is_refused() {
    let workspace = Workspace::new();
    workspace.write(
        "vendor/leaf/Cargo.toml",
        "[package]\nname = 'leaf'\n[dependencies]\nmore = { path = '../more' }\n",
    );
    let refused = workspace.inputs(&["a"], &[("leaf", "vendor/leaf")], &[]);
    assert!(refused.unwrap_err().contains("another local package"));
}

#[test]
fn a_local_package_only_the_lockfile_holds_is_refused() {
    let workspace = Workspace::new();
    workspace.write(
        "Cargo.lock",
        &format!("{LOCK}\n[[package]]\nname = 'hidden'\nversion = '0.1.0'\n"),
    );
    let refused = workspace.inputs(&["a"], &[], &[]);
    assert!(refused.unwrap_err().contains("hidden"));
}

#[test]
fn a_patched_local_package_is_keyed_for_every_target() {
    let workspace = Workspace::new();
    workspace.write(
        "Cargo.toml",
        "[workspace]\nmembers = ['a', 'b', 'shared']\n\
         [patch.crates-io]\nserde = { path = 'patched/serde' }\n",
    );
    workspace.write("patched/serde/Cargo.toml", "[package]\nname = 'serde'\n");
    workspace.write(
        "Cargo.lock",
        &format!("{LOCK}\n[[package]]\nname = 'serde'\nversion = '1.0.1'\n"),
    );
    let (found, _) = workspace.inputs(&["b"], &[], &[]).unwrap();
    assert_eq!(workspace.relative(&found.folders), ["b", "patched/serde"]);
}

#[test]
fn a_cargo_config_that_names_its_own_compiler_is_refused() {
    let workspace = Workspace::new();
    workspace.write(
        ".cargo/config.toml",
        "[build]\nrustc = '/opt/other/rustc'\n",
    );
    let refused = workspace.inputs(&["a"], &[], &[]);
    assert!(refused.unwrap_err().contains("names a compiler"));
}

#[test]
fn programs_around_the_compiler_and_the_tests_are_keyed() {
    let workspace = Workspace::new();
    for name in ["tools/wrap", "my tools/outer", "tools/run", "bin/doc"] {
        workspace.program(name);
    }
    // An argument is read, not started, so it is keyed without an execute bit.
    workspace.write("tools/run.sh", "");
    workspace.write(
        ".cargo/config.toml",
        "[build]\nrustc-wrapper = 'my tools/outer'\nrustdoc = 'doc'\n\
         [target.'cfg(unix)']\nrunner = ['sh', 'tools/run.sh']\n\
         [target.wasm32-unknown-unknown]\nrunner = 'not-installed --flag'\n",
    );
    let root = workspace.root();
    let path = root.join("bin").display().to_string();
    let env = [
        ("PATH", path.as_str()),
        ("RUSTC_WORKSPACE_WRAPPER", "tools/wrap"),
        (
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
            "tools/run -q",
        ),
    ];
    let (found, _) = workspace.inputs(&["a"], &[], &env).unwrap();
    for name in [
        "tools/wrap",
        "my tools/outer",
        "tools/run",
        "tools/run.sh",
        "bin/doc",
    ] {
        assert!(found.files.contains(&root.join(name)), "{name}: {found:?}");
    }
    assert!(says(&found, "not-installed is absent", &root), "{found:?}");
    workspace.program("bin/not-installed");
    let (later, _) = workspace.inputs(&["a"], &[], &env).unwrap();
    assert!(!says(&later, "not-installed is absent", &root), "{later:?}");
}

/// Whether the facts hold what the settings say of one program. A fact keeps only the digest.
fn says(found: &PassInputs, said: &str, root: &Path) -> bool {
    let fact = Fact::set_by_a_person("program", said, root);
    found.facts.contains(&fact)
}

/// A runner's words can hold a credential, as in `env TOKEN=… run`.
#[test]
fn no_word_of_a_runner_stands_in_the_facts() {
    let workspace = Workspace::new();
    let runner = "sh TOKEN=s3cr3t-sentinel";
    let config = format!("[target.'cfg(unix)']\nrunner = '{runner}'\n");
    workspace.write(".cargo/config.toml", &config);
    let env = [
        ("PATH", "/bin"),
        ("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER", runner),
    ];
    let (found, _) = workspace.inputs(&["a"], &[], &env).unwrap();
    let absent = "TOKEN=s3cr3t-sentinel is absent";
    assert!(says(&found, absent, &workspace.root()), "{found:?}");
    assert!(!format!("{found:?}").contains("s3cr3t"), "{found:?}");
}

/// The passes that a home holds stay good for a target whose settings name no program.
#[test]
fn a_target_without_a_runner_or_a_wrapper_keeps_its_facts_as_they_were() {
    let (found, _) = Workspace::new().inputs(&["a"], &[], &[]).unwrap();
    let facts: Vec<_> = found.facts.iter().map(|f| (f.name(), f.value())).collect();
    let targets = "a a lib\na build-script-build custom-build\n\
                   shared build-script-build custom-build\nshared shared lib";
    let as_they_were = [
        ("cargo", "cargo 1.100.1 (fixture)\n"),
        ("rustc", "rustc 1.100.1 (fixture)\n"),
        ("build targets", targets),
    ];
    assert_eq!(facts, as_they_were);
}

/// The system starts the first candidate on the search path that it may execute, so a file before
/// it without the execute bit is passed over, and the one that runs is the one keyed.
#[cfg(unix)]
#[test]
fn a_program_on_the_search_path_is_the_first_one_the_system_can_start() {
    let workspace = Workspace::new();
    for name in [
        "first/testrun",
        "second/testrun",
        "first/testwrap",
        "second/testwrap",
    ] {
        workspace.write(name, "#!/bin/sh\n");
    }
    workspace.mode("second/testrun", 0o755);
    workspace.mode("second/testwrap", 0o755);
    workspace.write(
        ".cargo/config.toml",
        "[target.'cfg(unix)']\nrunner = 'testrun'\n",
    );
    let root = workspace.root();
    let path = std::env::join_paths([root.join("first"), root.join("second")]).unwrap();
    let path = path.to_str().unwrap();
    let env = [("PATH", path), ("RUSTC_WRAPPER", "testwrap")];
    let (found, _) = workspace.inputs(&["a"], &[], &env).unwrap();
    for name in ["testrun", "testwrap"] {
        let runs = root.join("second").join(name);
        assert!(found.files.contains(&runs), "{name}: {found:?}");
        assert!(!found.files.contains(&root.join("first").join(name)));
        let named = format!("{name} is {}", runs.display());
        assert!(says(&found, &named, &root), "{named}: {found:?}");
    }
    // With no candidate the system can start, the setting names no program, and one that appears
    // later changes what the settings say.
    workspace.mode("second/testrun", 0o644);
    let (none, _) = workspace.inputs(&["a"], &[], &env).unwrap();
    assert!(says(&none, "testrun is absent", &root), "{none:?}");
    workspace.mode("first/testrun", 0o755);
    let (later, _) = workspace.inputs(&["a"], &[], &env).unwrap();
    let named = format!("testrun is {}", root.join("first/testrun").display());
    assert!(says(&later, &named, &root), "{named}: {later:?}");
}

#[test]
fn a_tool_that_cannot_answer_refuses_the_key() {
    let workspace = Workspace::new();
    let refused = inputs(&workspace.root(), &rust(&["a"]), &BTreeMap::new(), &|_| {
        Err("cargo could not start".into())
    });
    assert_eq!(refused.unwrap_err(), "cargo could not start");
}

#[test]
fn the_cargo_home_the_target_environment_names_is_read() {
    let workspace = Workspace::new();
    workspace.write("elsewhere/config.toml", "[build]\nrustflags = []\n");
    let home = workspace.root().join("elsewhere");
    let (found, _) = workspace
        .inputs(&["a"], &[], &[("CARGO_HOME", home.to_str().unwrap())])
        .unwrap();
    assert!(found.files.contains(&home.join("config.toml")), "{found:?}");
}

#[test]
fn a_cargo_home_config_from_the_target_environment_is_checked_too() {
    let workspace = Workspace::new();
    workspace.write(
        "elsewhere/config.toml",
        "[build]\nrustc = '/opt/other/rustc'\n",
    );
    let home = workspace.root().join("elsewhere");
    let refused = workspace.inputs(&["a"], &[], &[("CARGO_HOME", home.to_str().unwrap())]);
    assert!(refused.unwrap_err().contains("names a compiler"));
}

#[test]
fn an_environment_that_places_no_cargo_home_is_refused() {
    let workspace = Workspace::new();
    let metadata = workspace.metadata(&[]);
    let refused = inputs(
        &workspace.root(),
        &rust(&["a"]),
        &BTreeMap::new(),
        &|query| {
            Ok(if query.args[0] == "metadata" {
                metadata.clone()
            } else {
                "rustc 1.100.1 (fixture)\n".into()
            })
        },
    );
    assert!(refused.unwrap_err().contains("Cargo home"));
}

/// Rustup's `cargo` puts `<cargo home>/bin` first on the search path of each program Cargo starts,
/// so the copy there may run instead of the one the search path finds first, and both are keyed.
#[cfg(unix)]
#[test]
fn a_program_in_the_cargo_home_is_keyed_beside_the_one_on_the_search_path() {
    let workspace = Workspace::new();
    workspace.program("tools/testwrap");
    workspace.program("cargo-home/bin/testwrap");
    let root = workspace.root();
    let (tools, home) = (root.join("tools"), root.join("cargo-home"));
    let env = [
        ("PATH", tools.to_str().unwrap()),
        ("CARGO_HOME", home.to_str().unwrap()),
        ("RUSTC_WRAPPER", "testwrap"),
    ];
    let (found, _) = workspace.inputs(&["a"], &[], &env).unwrap();
    for copy in [tools.join("testwrap"), home.join("bin/testwrap")] {
        assert!(found.files.contains(&copy), "{copy:?}: {found:?}");
        let named = format!("testwrap is {}", copy.display());
        assert!(says(&found, &named, &root), "{named}: {found:?}");
    }
}

/// Cargo starts a program its settings name from more than one folder, such as the workspace's
/// root and the folder Cargo started in, so a relative entry of `PATH` can lead each start to
/// another program.
#[cfg(unix)]
#[test]
fn a_program_found_through_a_relative_search_path_keeps_no_pass() {
    let workspace = Workspace::new();
    workspace.program("tools/testwrap");
    for search in ["tools", "/usr/bin:.", "/usr/bin::/bin"] {
        let env = [("PATH", search), ("RUSTC_WRAPPER", "testwrap")];
        let why = workspace.inputs(&["a"], &[], &env).unwrap_err();
        assert!(why.contains("testwrap"), "{why}");
    }
    // A program named by its path is found the same way from every folder.
    let named = workspace.root().join("tools/testwrap");
    let env = [
        ("PATH", "tools"),
        ("RUSTC_WRAPPER", named.to_str().unwrap()),
    ];
    assert!(workspace.inputs(&["a"], &[], &env).is_ok());
}
