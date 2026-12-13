//! A test that loads a shared library finds it as it does under `cargo test`.

use super::rust_pool::{target, workspace};
use crate::common::{code, fixture, stdout};
use serde_json::Value;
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
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(root)
        .output()
        .expect("cargo");
    assert!(lock.status.success(), "{lock:?}");
    let home = sample.home.path().join("fastgate");
    let out = fixture::run(root, &home, &["run", "app", "--json"], &[]);
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert_eq!(target(&doc, "app")["cases"]["passed"], 1, "{doc}");
}
