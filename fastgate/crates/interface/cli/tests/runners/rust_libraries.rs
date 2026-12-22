//! A test that loads a shared library finds it as it does under `cargo test`.

use super::rust_pool::{log, workspace};
use crate::common::cargo::generate_lockfile;
use crate::common::{fixture, target};
use std::fs;

/// `app`'s one test calls into a C library its dependency's build script compiled, and into a Rust
/// crate built as a shared library. The loader finds neither without the folders Cargo names. Its
/// unit test also reads the variable of `app`'s program, which Cargo gives integration tests only.
#[test]
fn a_test_loads_the_shared_libraries_its_build_made() {
    let sample = workspace(
        "[target.app]\nrunner = 'rust'\npackages = ['app']\n",
        &[
            (
                "native",
                "unsafe extern \"C\" { fn demo() -> i32; }\n\
                 pub fn seven() -> i32 { unsafe { demo() } }\n",
            ),
            ("shared", "pub fn nine() -> i32 { 9 }\n"),
            (
                "app",
                "#[test] fn both() {\n\
                 assert_eq!((native::seven(), shared::nine()), (7, 9));\n\
                 assert!(std::env::var_os(\"CARGO_BIN_EXE_app\").is_none());\n}\n",
            ),
        ],
    );
    let root = sample.dir.path();
    fs::write(root.join("app/src/main.rs"), "fn main() {}\n").expect("program");
    fs::write(
        root.join("native/build.rs"),
        r#"fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(format!("{out}/demo.c"), "int demo(void) { return 7; }\n").unwrap();
    let made = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-o", &format!("{out}/libdemo.so"), &format!("{out}/demo.c")])
        .status()
        .unwrap();
    assert!(made.success());
    println!("cargo::rustc-link-search=native={out}");
    println!("cargo::rustc-link-lib=dylib=demo");
}
"#,
    )
    .expect("build script");
    let append = |name: &str, text: &str| {
        let path = root.join(name).join("Cargo.toml");
        let manifest = fs::read_to_string(&path).expect("manifest");
        fs::write(path, format!("{manifest}{text}")).expect("manifest");
    };
    append("shared", "[lib]\ncrate-type = ['dylib']\n");
    append(
        "app",
        "native = { path = '../native' }\nshared = { path = '../shared' }\n",
    );
    generate_lockfile(root);
    let home = sample.home.path().join("fastgate");
    let (doc, exit) = fixture::run_json(root, &home, &["run", "app", "--json"], &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app")["cases"]["passed"], 1, "{doc}");
}

/// The test binary of a proc macro's own crate loads Rust's shared runtime. Cargo hands the tests
/// it starts a loader path that holds it, so the path is emptied here.
#[test]
fn a_proc_macros_own_tests_find_rusts_runtime() {
    let sample = workspace(
        "[target.app]\nrunner = 'rust'\npackages = ['app']\n",
        &[("app", "#[test] fn it() {}\n")],
    );
    let root = sample.dir.path();
    let path = root.join("app/Cargo.toml");
    let manifest = fs::read_to_string(&path).expect("manifest");
    fs::write(&path, format!("{manifest}[lib]\nproc-macro = true\n")).expect("manifest");
    generate_lockfile(root);
    let home = sample.home.path().join("fastgate");
    let no_path = [("LD_LIBRARY_PATH", ""), ("DYLD_FALLBACK_LIBRARY_PATH", "")];
    let (doc, exit) = fixture::run_json(root, &home, &["run", "app", "--json"], &no_path);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(target(&doc, "app")["cases"]["passed"], 1, "{doc}");
}

/// Cargo names the folder of Rust's own libraries to every test, not only to those that load one.
/// `quick`'s test starts while the macro crate's build script waits for it, so before Cargo built the
/// macro's own test. Its variables are those of the built binary, so its one start counts. Cargo
/// needs a second job for it while the build script waits.
#[test]
fn a_test_that_starts_before_a_proc_macros_own_test_is_built_runs_once() {
    let sample = workspace(
        "[share]\ncpu = '4'\n[target.app]\nrunner = 'rust'\npackages = ['quick', 'made']\n",
        &[
            (
                "quick",
                r#"#[test] fn quick() {
    marks::mark_and_wait(&format!("quick-{}", std::process::id()), 1);
    let name = if cfg!(target_os = "macos") { "DYLD_FALLBACK_LIBRARY_PATH" } else { "LD_LIBRARY_PATH" };
    let path = std::env::var_os(name).unwrap();
    let rusts = std::env::split_paths(&path).any(|dir| dir.parent().unwrap().parent().unwrap().ends_with("rustlib"));
    assert!(rusts, "{path:?}");
}
"#,
            ),
            ("made", "#[test] fn it() {}\n"),
        ],
    );
    let root = sample.dir.path();
    let path = root.join("made/Cargo.toml");
    let manifest = fs::read_to_string(&path).expect("manifest");
    fs::write(&path, format!("{manifest}[lib]\nproc-macro = true\n")).expect("manifest");
    fs::write(
        root.join("made/build.rs"),
        r#"fn main() {
    let marks = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../case-marks");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    while !marks.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#,
    )
    .expect("build script");
    generate_lockfile(root);
    let home = sample.home.path().join("fastgate");
    let queue = [crate::common::FIXED_QUEUE, crate::common::RUN_MEMORY];
    let (doc, exit) = fixture::run_json(root, &home, &["run", "app", "--json"], &queue);
    let log = log(target(&doc, "app"));
    assert_eq!(exit, 0, "{doc}\n{log}");
    assert!(
        log.contains("of the cases started before the target's build ended"),
        "{log}"
    );
    let starts = fs::read_dir(root.join("case-marks"))
        .expect("marks")
        .count();
    assert_eq!(starts, 1, "{log}");
}
