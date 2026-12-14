use super::*;
use serde_json::{Value, json};

/// One module at `dir` with package `p`, whose test program is built from `p`, its test variant
/// and `others`.
fn read(dir: &std::path::Path, mut tested: Value, others: &[Value]) -> Result<Wide, String> {
    let module = json!({"Path": "m", "Main": true, "Dir": dir});
    let own = |package: &mut Value| {
        package["Module"] = module.clone();
        package["Dir"] = json!(dir.join("p"));
    };
    tested["ImportPath"] = json!("m/p [m/p.test]");
    own(&mut tested);
    let mut plain = json!({"ImportPath": "m/p", "Name": "p"});
    plain["TestImports"] = tested["TestImports"].take();
    if plain["TestImports"].is_null() {
        plain["TestImports"] = json!([]);
    }
    tested["TestImports"] = json!([]);
    own(&mut plain);
    let mut program = json!({
        "ImportPath": "m/p.test", "Name": "main", "GoFiles": ["/cache/main.go"],
        "Imports": ["os", "m/p [m/p.test]"],
    });
    own(&mut program);
    let os = json!({"ImportPath": "os", "Standard": true, "Imports": ["syscall"]});
    let exec = json!({"ImportPath": "os/exec", "Standard": true});
    let all = [plain, tested, program, os, exec];
    let printed: String = all.iter().chain(others).map(Value::to_string).collect();
    Wide::read(&printed)
}

fn why(dir: &std::path::Path, tested: Value, others: &[Value]) -> Option<String> {
    let wide = read(dir, tested, others).expect("packages");
    wide.why("m/p").map(str::to_owned)
}

fn library(fields: Value) -> Value {
    let mut package = json!({
        "ImportPath": "lib", "Name": "lib",
        "Module": {"Path": "lib", "Version": "v1.0.0", "Dir": "/modules/lib"},
    });
    for (name, value) in fields.as_object().expect("fields") {
        package[name] = value.clone();
    }
    package
}

#[test]
fn own_code_that_starts_programs_loads_plug_ins_or_calls_c_is_wide() {
    let dir = tempfile::tempdir().expect("module");
    let why = |tested| why(dir.path(), tested, &[]);
    assert_eq!(why(json!({"Imports": ["os"]})), None);
    let exec = why(json!({"Imports": ["os/exec"]})).expect("wide");
    assert!(exec.contains("can start other programs"), "{exec}");
    assert!(why(json!({"CgoFiles": ["c.go"]})).is_some());
    assert!(why(json!({"SwigFiles": ["c.swig"]})).is_some());
}

#[test]
fn own_code_below_the_tested_package_counts_and_so_does_a_local_replacement() {
    let dir = tempfile::tempdir().expect("module");
    let imports = || json!({"Imports": ["lib"]});
    let local = json!({"Path": "lib", "Version": "v1.0.0", "Replace": {"Path": "../lib"}});
    let fork = json!({
        "Path": "lib", "Version": "v1.0.0", "Replace": {"Path": "fork", "Version": "v1.0.1"},
    });
    for (module, wide) in [(local, true), (fork, false), (Value::Null, true)] {
        let package = library(json!({"Imports": ["os/exec"], "Module": module}));
        assert_eq!(why(dir.path(), imports(), &[package]).is_some(), wide);
    }
}

#[test]
fn a_library_counts_when_it_calls_c_or_when_test_code_asks_it_to_start_programs() {
    let dir = tempfile::tempdir().expect("module");
    let starts = || library(json!({"Imports": ["os/exec"]}));
    let through = json!({"Imports": ["lib"]});
    assert_eq!(why(dir.path(), through.clone(), &[starts()]), None);
    let asked = json!({"Imports": ["lib"], "TestImports": ["lib"]});
    assert!(why(dir.path(), asked, &[starts()]).is_some());
    let c = library(json!({"CgoFiles": ["c.go"]}));
    assert!(why(dir.path(), through, &[c]).is_some());
}

#[test]
fn own_source_that_leaves_the_module_or_skips_the_os_package_is_wide() {
    let dir = tempfile::tempdir().expect("module");
    std::fs::create_dir(dir.path().join("p")).expect("package");
    let file = dir.path().join("p/p.go");
    let why = |text: &str| {
        std::fs::write(&file, text).expect("source");
        why(dir.path(), json!({"GoFiles": ["p.go"]}), &[])
    };
    assert_eq!(why("os.ReadFile(\"../README.md\")"), None);
    assert!(why("os.ReadFile(\"../../README.md\")").is_some());
    assert!(why("syscall.Open(name, 0, 0)").is_some());
    assert!(why("os.StartProcess(name, nil, nil)").is_some());
}

#[test]
fn an_answer_that_is_not_whole_is_an_error() {
    let dir = tempfile::tempdir().expect("module");
    assert!(read(dir.path(), json!({"Imports": ["lib"]}), &[]).is_err());
    assert!(Wide::read("go: no such package").is_err());
}

#[test]
fn only_a_package_whose_code_cannot_have_other_source_read_may_rest() {
    let dir = tempfile::tempdir().expect("module");
    std::fs::create_dir(dir.path().join("p")).expect("package");
    let rests = |text: &str, files: &str| {
        std::fs::write(dir.path().join("p/p.go"), text).expect("source");
        let tested = json!({"Imports": ["os/exec"], files: ["p.go"]});
        let wide = read(dir.path(), tested, &[]).expect("packages");
        assert!(wide.why("m/p").is_some(), "{text}");
        wide.reads_no_other_source("m/p")
    };
    for files in ["GoFiles", "CgoFiles"] {
        assert!(rests("exec.Command(os.Args[0])", files));
        // Each stands behind the first reason, which is that the package starts programs.
        assert!(!rests("exec.Command(\"go\", \"build\")", files));
        assert!(!rests("os.ReadFile(\"../../main.go\")", files));
    }
}
