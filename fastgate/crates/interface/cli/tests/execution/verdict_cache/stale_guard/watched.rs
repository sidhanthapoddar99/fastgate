//! Permanent proofs that a pass answers only for what its build read outside the declared inputs:
//! watched folders, symlink chains, environment variables, folders a proc macro tracks, build
//! targets Cargo finds by name, and files in the output folder that Cargo did not write.

use super::*;
use std::os::unix::fs::symlink;

fn run_leaf_env(project: &Project, env: &[(&str, &str)]) -> (i32, Value) {
    run_targets(project, &[], &["leaf"], env)
}

#[test]
fn watched_folder_and_linked_subfolder_changes_invalidate_declared_pass() {
    if common::guard_off() {
        return;
    }
    let build_rs = r#"
fn count_all(p: &std::path::Path) -> usize {
    let Ok(rd) = std::fs::read_dir(p) else { return 0; };
    let mut n = 0;
    for e in rd.flatten() {
        n += 1;
        let path = e.path();
        if std::fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
            n += count_all(&path);
        }
    }
    n
}
fn main() {
    println!("cargo::rerun-if-changed=../proto");
    println!("cargo::rustc-env=PROTO_COUNT={}", count_all(std::path::Path::new("../proto")));
}
"#;
    let project = build_script_workspace(build_rs, &[("proto/a.proto", "a\n")]);
    let root = project.sample.dir.path();
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 { if env!(\"PROTO_COUNT\") == \"1\" { 3 } else { 4 } }\n",
    )
    .unwrap();
    commit_workspace(root);

    std::thread::sleep(std::time::Duration::from_millis(2100));
    let (c1, w1) = run_leaf(&project);
    assert_eq!(c1, 0, "{w1:#}");
    let (c2, w2) = run_leaf(&project);
    assert_eq!(c2, 0, "{w2:#}");
    assert!(matched_pass(&w2), "warm pass should reuse: {w2:#}");

    // Adding a new file to the watched folder must invalidate reuse and fail.
    fs::write(root.join("proto/b.proto"), "b\n").unwrap();
    let (cf, after_file) = run_leaf(&project);
    assert_eq!(
        cf, 1,
        "new file in watched folder must fail: {after_file:#}"
    );
    assert!(!matched_pass(&after_file));

    // Removing b.proto restores passing; adding an empty subdirectory must invalidate too.
    fs::remove_file(root.join("proto/b.proto")).unwrap();
    let (cr, restored) = run_leaf(&project);
    assert_eq!(cr, 0, "{restored:#}");
    fs::create_dir(root.join("proto/emptydir")).unwrap();
    let (ce, after_empty_dir) = run_leaf(&project);
    assert_eq!(
        ce, 1,
        "empty subfolder in watched folder must fail: {after_empty_dir:#}"
    );
    assert!(!matched_pass(&after_empty_dir));

    // A linked subfolder inside the watched folder tracks changes inside its target too.
    fs::remove_dir(root.join("proto/emptydir")).unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    symlink("../sub", root.join("proto/linked")).unwrap();
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 { if env!(\"PROTO_COUNT\") == \"2\" { 3 } else { 4 } }\n",
    )
    .unwrap();
    commit_workspace(root);
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(run_leaf(&project).0, 0);
    let (_, reused_link) = run_leaf(&project);
    assert!(matched_pass(&reused_link), "{reused_link:#}");

    fs::write(root.join("sub/added"), "x\n").unwrap();
    let (cl, after_linked_add) = run_leaf(&project);
    assert_eq!(
        cl, 1,
        "file added inside linked subfolder must fail: {after_linked_add:#}"
    );
    assert!(!matched_pass(&after_linked_add));
}

/// The build read one state of a watched folder that Git ignores, and the folder changed before
/// the pass was stored. The pass answers for what the build read, so it must not be kept for the
/// folder's later state.
#[test]
fn watched_folder_that_changes_after_the_build_keeps_no_pass() {
    if common::guard_off() {
        return;
    }
    let count_files = r#"
fn main() {
    println!("cargo::rerun-if-changed=../proto");
    let n: usize = std::fs::read_dir("../proto").unwrap().flatten()
        .map(|e| std::fs::read_to_string(e.path()).unwrap().trim().len()).sum();
    println!("cargo::rustc-env=PROTO_SIZE={n}");
}
"#;
    // The case itself changes the folder: first with a new file, then with a file's content.
    for change in ["b.proto", "a.proto"] {
        let project = build_script_workspace(count_files, &[("proto/a.proto", "a\n")]);
        let root = project.sample.dir.path();
        fs::write(root.join(".gitignore"), "/target\n/proto\n").unwrap();
        fs::write(
            root.join("mathlib/src/lib.rs"),
            "pub fn value() -> i32 { if env!(\"PROTO_SIZE\") == \"1\" { 3 } else { 4 } }\n",
        )
        .unwrap();
        fs::write(
            root.join("leaf/src/lib.rs"),
            format!(
                "#[test]\nfn witness() {{\n    let file = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../proto/{change}\");\n    std::fs::write(file, \"bb\").unwrap();\n    assert_eq!(mathlib::value(), 3);\n}}\n"
            ),
        )
        .unwrap();
        commit_workspace(root);
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let (first, report) = run_leaf(&project);
        assert_eq!(first, 0, "{change}: {report:#}");
        let (second, report) = run_leaf(&project);
        assert!(
            !matched_pass(&report),
            "{change}: the pass was reused for a folder no build read: {report:#}"
        );
        assert_eq!(second, 1, "{change}: {report:#}");
    }
}

#[test]
fn symlink_on_the_way_retarget_and_escape_are_handled_safely() {
    if common::guard_off() {
        return;
    }
    let project = workspace();
    let root = project.sample.dir.path();
    fs::create_dir_all(root.join("sch/a")).unwrap();
    fs::create_dir_all(root.join("sch/b")).unwrap();
    fs::write(root.join("sch/a/v.rs"), PASSING_LIB).unwrap();
    fs::write(root.join("sch/b/v.rs"), FAILING_LIB).unwrap();
    symlink("a", root.join("sch/cur")).unwrap();
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "include!(\"../../sch/cur/v.rs\");\n",
    )
    .unwrap();
    commit_workspace(root);

    std::thread::sleep(std::time::Duration::from_millis(2100));
    let (c1, r1) = run_leaf(&project);
    assert_eq!(c1, 0, "{r1:#}");
    let (_, warm) = run_leaf(&project);
    assert!(matched_pass(&warm), "run1:\n{r1:#}\nwarm:\n{warm:#}");

    // Retargeting `sch/cur` from `a` to `b` must invalidate the pass and fail.
    fs::remove_file(root.join("sch/cur")).unwrap();
    symlink("b", root.join("sch/cur")).unwrap();
    commit_workspace(root);
    let (ca, after) = run_leaf(&project);
    assert_eq!(ca, 1, "retargeted symlink must fail: {after:#}");
    assert!(!matched_pass(&after));

    // A symlink chain leaving the checkout must refuse to store the pass.
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("v.rs"), PASSING_LIB).unwrap();
    fs::remove_file(root.join("sch/cur")).unwrap();
    symlink(outside.path(), root.join("sch/cur")).unwrap();
    commit_workspace(root);
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let (c1, run1) = run_leaf(&project);
    assert_eq!(c1, 0, "{run1:#}");
    let (c2, run2) = run_leaf(&project);
    assert_eq!(c2, 0, "{run2:#}");
    assert!(
        !matched_pass(&run2),
        "symlink leaving checkout must refuse to store a reusable pass: {run2:#}"
    );
}

/// Both file names of a module can be in use at once, so a build from such a tree is as good as any.
#[test]
fn two_files_of_one_module_name_do_not_stop_reuse() {
    if common::guard_off() {
        return;
    }
    let project = workspace();
    let root = project.sample.dir.path();
    let source = root.join("mathlib/src");
    fs::create_dir_all(source.join("foo")).unwrap();
    fs::write(source.join("foo.rs"), PASSING_LIB).unwrap();
    fs::write(source.join("foo/mod.rs"), PASSING_LIB).unwrap();
    fs::write(
        source.join("lib.rs"),
        "#[path = \"foo/mod.rs\"]\npub mod other;\n#[path = \"foo.rs\"]\nmod foo;\n\
         pub fn value() -> i32 { foo::value() }\n",
    )
    .unwrap();
    commit_workspace(root);
    settle_pass(&project);
}

/// Cargo finds `build.rs` by its name, so one that Git ignores still changes the build.
#[test]
fn ignored_file_that_adds_a_build_target_invalidates_declared_pass() {
    if common::guard_off() {
        return;
    }
    let project = workspace();
    let root = project.sample.dir.path();
    fs::write(root.join(".gitignore"), "/target\n/mathlib/build.rs\n").unwrap();
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 { if option_env!(\"FROM_SCRIPT\").is_some() { 4 } else { 3 } }\n",
    )
    .unwrap();
    commit_workspace(root);
    settle_pass(&project);

    fs::write(
        root.join("mathlib/build.rs"),
        "fn main() { println!(\"cargo::rustc-env=FROM_SCRIPT=1\"); }\n",
    )
    .unwrap();
    let (code, after) = run_leaf(&project);
    assert_eq!(code, 1, "the new build script must run: {after:#}");
    assert!(!matched_pass(&after));
}

/// A file that some script or another Cargo call put in the output folder has no unit that answers
/// for it.
#[test]
fn file_in_the_output_folder_that_this_build_did_not_write_is_an_input() {
    if common::guard_off() {
        return;
    }
    for folder in ["target/generated", "target/wasm/release/deps"] {
        let project = workspace();
        let root = project.sample.dir.path();
        let generated = root.join(folder).join("value.rs");
        fs::create_dir_all(generated.parent().unwrap()).unwrap();
        fs::write(root.join(folder).join("../.cargo-lock"), "").unwrap();
        fs::write(&generated, PASSING_LIB).unwrap();
        fs::write(
            root.join("mathlib/src/lib.rs"),
            format!("include!(\"../../{folder}/value.rs\");\n"),
        )
        .unwrap();
        commit_workspace(root);
        settle_pass(&project);

        write_with_restored_mtime(&generated, FAILING_LIB);
        for attempt in ["first", "second"] {
            let (code, after) = run_leaf(&project);
            assert_eq!(code, 1, "{folder}, {attempt}: {after:#}");
            assert!(!matched_pass(&after));
        }
    }
}

/// The compiler names the variables a crate reads, and one that no key holds prevents a pass.
#[test]
fn variable_the_compiler_read_and_no_key_holds_keeps_no_pass() {
    if common::guard_off() {
        return;
    }
    let project = workspace();
    let root = project.sample.dir.path();
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 { if option_env!(\"OLDPWD\") == Some(\"/four\") { 4 } else { 3 } }\n",
    )
    .unwrap();
    commit_workspace(root);
    std::thread::sleep(Duration::from_millis(2100));
    for attempt in ["first", "second"] {
        let (code, report) = run_leaf_env(&project, &[("OLDPWD", "/three")]);
        assert_eq!(code, 0, "{attempt}: {report:#}");
        assert!(!matched_pass(&report), "{attempt}: {report:#}");
    }
}

#[test]
fn rerun_if_env_changed_invalidates_on_change_and_refuses_unkeyed_vars() {
    if common::guard_off() {
        return;
    }
    let build_rs = r#"
fn main() {
    println!("cargo::rerun-if-env-changed=FG_BUILD_VAL");
    let v = std::env::var("FG_BUILD_VAL").unwrap_or_else(|_| "3".into());
    println!("cargo::rustc-env=BUILD_VAL={v}");
}
"#;
    let project = build_script_workspace(build_rs, &[]);
    let root = project.sample.dir.path();
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 { env!(\"BUILD_VAL\").parse().unwrap_or(0) }\n",
    )
    .unwrap();
    commit_workspace(root);

    std::thread::sleep(std::time::Duration::from_millis(2100));
    let (c1, r1) = run_leaf_env(&project, &[("FG_BUILD_VAL", "3")]);
    assert_eq!(c1, 0, "{r1:#}");
    let (c2, r2) = run_leaf_env(&project, &[("FG_BUILD_VAL", "3")]);
    assert_eq!(c2, 0, "{r2:#}");
    assert!(matched_pass(&r2), "{r2:#}");

    let (c3, r3) = run_leaf_env(&project, &[("FG_BUILD_VAL", "4")]);
    assert_eq!(c3, 1, "changed env var must invalidate pass: {r3:#}");
    assert!(!matched_pass(&r3));

    // Watching an unkeyed env var (`OLDPWD`) must refuse to store a reusable pass.
    fs::write(
        root.join("mathlib/build.rs"),
        "fn main() { println!(\"cargo::rerun-if-env-changed=OLDPWD\"); println!(\"cargo::rustc-env=BUILD_VAL=3\"); }\n",
    )
    .unwrap();
    commit_workspace(root);
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let (cu1, u1) = run_leaf(&project);
    assert_eq!(cu1, 0, "{u1:#}");
    let (cu2, u2) = run_leaf(&project);
    assert_eq!(cu2, 0, "{u2:#}");
    assert!(
        !matched_pass(&u2),
        "unkeyed rerun-if-env-changed must refuse to store: {u2:#}"
    );
}

#[test]
fn proc_macro_tracked_folder_invalidates_declared_pass_on_new_file() {
    if common::guard_off() {
        return;
    }
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join("fastgate.toml"), TARGETS).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = '3'\nmembers = ['dirmac', 'mathlib', 'leaf']\n",
    )
    .unwrap();
    fs::write(root.join(".gitignore"), "/target\n/assets\n").unwrap();
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::write(root.join("assets/a.txt"), "a").unwrap();

    fs::create_dir_all(root.join("dirmac/src")).unwrap();
    fs::write(
        root.join("dirmac/Cargo.toml"),
        "[package]\nname = 'dirmac'\nversion = '0.1.0'\nedition = '2024'\n[lib]\nproc-macro = true\n",
    )
    .unwrap();
    fs::write(
        root.join("dirmac/src/lib.rs"),
        r#"#![feature(proc_macro_tracked_path)]
use proc_macro::TokenStream;
#[proc_macro]
pub fn count_assets(_input: TokenStream) -> TokenStream {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets");
    proc_macro::tracked::path(dir.to_str().unwrap());
    let n = std::fs::read_dir(&dir).map(|rd| rd.count()).unwrap_or(0);
    let val = if n == 1 { 3 } else { 4 };
    format!("{val}").parse().unwrap()
}
"#,
    )
    .unwrap();
    write_crate(
        root,
        "mathlib",
        "[dependencies]\ndirmac = { path = '../dirmac' }\n",
        "pub fn value() -> i32 { dirmac::count_assets!() }\n",
    );
    write_crate(
        root,
        "leaf",
        "[dependencies]\nmathlib = { path = '../mathlib' }\n",
        "#[test]\nfn witness() { assert_eq!(mathlib::value(), 3); }\n",
    );
    commit_workspace(root);
    let project = Project::new(sample);
    let root = project.sample.dir.path();

    std::thread::sleep(std::time::Duration::from_millis(2100));
    let bootstrap = [("RUSTC_BOOTSTRAP", "1")];
    let (c1, w1) = run_leaf_env(&project, &bootstrap);
    assert_eq!(c1, 0, "{w1:#}");
    let (c2, w2) = run_leaf_env(&project, &bootstrap);
    assert_eq!(c2, 0, "{w2:#}");
    assert!(matched_pass(&w2), "{w2:#}");

    // Adding a gitignored file inside the proc-macro-tracked folder must invalidate reuse.
    fs::write(root.join("assets/b.txt"), "b").unwrap();
    let (ca, after) = run_leaf_env(&project, &bootstrap);
    assert_eq!(
        ca, 1,
        "new file in proc-macro-tracked folder must fail: {after:#}"
    );
    assert!(!matched_pass(&after));
}

#[test]
fn absent_watched_path_and_file_to_folder_swap_invalidate_declared_pass() {
    if common::guard_off() {
        return;
    }
    let build_rs = r#"
fn main() {
    println!("cargo::rerun-if-changed=../opt.txt");
    let p = std::path::Path::new("../opt.txt");
    let v = match std::fs::metadata(p) {
        Err(_) => "3",
        Ok(m) if m.is_file() => "5",
        Ok(_) => "6",
    };
    println!("cargo::rustc-env=OPT_VAL={v}");
}
"#;
    let project = build_script_workspace(build_rs, &[]);
    let root = project.sample.dir.path();
    fs::write(root.join(".gitignore"), "/target\n/opt.txt\n").unwrap();
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 { env!(\"OPT_VAL\").parse().unwrap_or(0) }\n",
    )
    .unwrap();
    commit_workspace(root);

    // Absent `../opt.txt` passes (OPT_VAL == 3), then appearing must fail.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(run_leaf(&project).0, 0);
    let (_, warm_absent) = run_leaf(&project);
    assert!(matched_pass(&warm_absent), "{warm_absent:#}");

    fs::write(root.join("opt.txt"), "present\n").unwrap();
    let (ca, after_appear) = run_leaf(&project);
    assert_eq!(
        ca, 1,
        "absent watched path appearing must fail: {after_appear:#}"
    );
    assert!(!matched_pass(&after_appear));

    // A watched regular file `../opt.txt` passes (OPT_VAL == 5), then replacing it with a
    // directory of the same name must invalidate and fail.
    fs::write(
        root.join("mathlib/src/lib.rs"),
        "pub fn value() -> i32 { if env!(\"OPT_VAL\") == \"5\" { 3 } else { 4 } }\n",
    )
    .unwrap();
    commit_workspace(root);
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(run_leaf(&project).0, 0);
    let (_, warm_file) = run_leaf(&project);
    assert!(matched_pass(&warm_file), "{warm_file:#}");

    fs::remove_file(root.join("opt.txt")).unwrap();
    fs::create_dir(root.join("opt.txt")).unwrap();
    let (cf, after_swap) = run_leaf(&project);
    assert_eq!(
        cf, 1,
        "watched file replaced by folder must fail: {after_swap:#}"
    );
    assert!(!matched_pass(&after_swap));
}
