//! Go packages built with C code, and the compilers and the `go` program a pass rests on.

use super::{TABLE, broke, config, kept, project, ran, with_cgo};
use crate::common::write;
use std::path::Path;

#[test]
fn a_cgo_package_keeps_no_pass_even_with_its_own_entry() {
    // Go's build cache does not see a header outside the package's folder, so neither Go nor a
    // table can say when the package's build is fresh.
    let promise = format!("{TABLE}\"example.test/m/c\" = [\"include/**\"]\n");
    let sample = project(Some(&promise), with_cgo);
    ran(&sample);
    ran(&sample);
}

#[test]
fn a_released_cgo_package_keeps_no_pass() {
    let sample = project(Some(TABLE), |dir| {
        let include = dir.join("include");
        let flags = format!("CGO_CFLAGS = '-I{}'\n", include.display());
        write(dir, "fastgate.toml", &config("", &flags));
        write(dir, "include/project_value.h", "#define PROJECT_VALUE 1\n");
        let module = "module example.test/m\n\ngo 1.24\n\nrequire example.test/dep v1.0.0\n";
        write(dir, "go.mod", module);
        let list = "# example.test/dep v1.0.0\n## explicit; go 1.24\nexample.test/dep\n";
        write(dir, "vendor/modules.txt", list);
        let dep = "package dep\n// #include <project_value.h>\nimport \"C\"\n\
                   func Value() int { return int(C.PROJECT_VALUE) }\n";
        write(dir, "vendor/example.test/dep/dep.go", dep);
        let test = "package b\nimport (\"testing\"; \"example.test/dep\")\n\
                    func TestValue(t *testing.T) { if dep.Value() != 1 { t.Fatal(dep.Value()) } }\n";
        write(dir, "b/b_test.go", test);
    });
    ran(&sample);
    ran(&sample);
    sample.write("include/project_value.h", "#error changed\n");
    // Go's build cache does not see the header either, so the run passes on the old build. What
    // counts here is that no pass answers for it.
    ran(&sample);
}

#[cfg(target_os = "linux")]
#[test]
fn a_c_compiler_of_the_checkout_keeps_no_pass_where_go_s_own_c_code_builds_with_it() {
    // A script of the checkout can pass the compiler any include path.
    let sample = project(Some(TABLE), |dir| {
        let path = std::env::var("PATH").unwrap();
        let more = format!(
            "CC = 'mycc'\nPATH = '{}:{path}'\n",
            dir.join("tools").display()
        );
        write(dir, "fastgate.toml", &config("", &more));
        executable(dir, "tools/mycc", "#!/bin/sh\nexec cc \"$@\"\n");
        write(dir, "b/b_test.go", USER_TEST);
    });
    ran(&sample);
    ran(&sample);
}

/// Package `b`'s test, which `os/user` builds with Go's own C code on Linux.
const USER_TEST: &str = "package b\nimport (\"os/user\"; \"testing\")\n\
    func TestUser(t *testing.T) { if _, err := user.Current(); err != nil { t.Fatal(err) } }\n";

#[cfg(unix)]
fn executable(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("fixture folder");
    crate::common::write_script(&path, text);
}

#[cfg(target_os = "linux")]
#[test]
fn the_c_compiler_go_finds_counts_and_not_a_file_before_it_that_is_no_program() {
    // Two folders outside the checkout come first on the path: a `gcc` that is no program, then
    // one that is, which Go starts for its own C code: at least to link it, when its build cache
    // has the rest.
    let real = std::process::Command::new("sh")
        .args(["-c", "command -v gcc"])
        .output();
    let real = String::from_utf8(real.expect("sh runs").stdout).unwrap();
    let tools = tempfile::tempdir().unwrap();
    let wrapper = |builds: &str| {
        format!(
            "#!/bin/sh\ncase \" $* \" in *\" --version \"*) exec '{}' \"$@\";; esac\n{builds}\n",
            real.trim()
        )
    };
    let (first, second) = (tools.path().join("first"), tools.path().join("second"));
    let sample = project(Some(TABLE), |dir| {
        let path = std::env::var("PATH").unwrap();
        let more = format!("PATH = '{}:{}:{path}'\n", first.display(), second.display());
        write(dir, "fastgate.toml", &config("", &more));
        write(dir, "b/b_test.go", USER_TEST);
    });
    write(tools.path(), "first/gcc", "not a program\n");
    executable(
        tools.path(),
        "second/gcc",
        &wrapper(&format!("exec '{}' \"$@\"", real.trim())),
    );
    ran(&sample);
    kept(&sample);
    let refuses = "echo 'the stand-in compiler refuses' >&2\nexit 1";
    executable(tools.path(), "second/gcc", &wrapper(refuses));
    broke(&sample, "the stand-in compiler refuses");
}

#[cfg(unix)]
#[test]
fn the_go_program_on_the_path_counts_by_content() {
    let out = std::process::Command::new("go")
        .args(["env", "GOROOT"])
        .output();
    let root = String::from_utf8(out.expect("go runs").stdout).unwrap();
    let go = Path::new(root.trim()).join("bin/go");
    let shim = |tests: &str| format!("#!/bin/sh\n{tests}exec '{}' \"$@\"\n", go.display());
    let sample = project(Some(TABLE), |dir| {
        let path = std::env::var("PATH").unwrap();
        let more = format!("PATH = '{}:{path}'\n", dir.join("tools").display());
        write(dir, "fastgate.toml", &config("", &more));
        executable(dir, "tools/go", &shim(""));
    });
    ran(&sample);
    kept(&sample);
    let refuses = "[ \"$1\" = test ] && { echo 'the stand-in go refuses' >&2; exit 3; }\n";
    sample.write("tools/go", &shim(refuses));
    broke(&sample, "the stand-in go refuses");
}

#[cfg(target_os = "linux")]
#[test]
fn go_s_own_c_code_under_a_compiler_setting_with_arguments_keeps_no_pass() {
    // `-I` in `CC` leads `os/user`'s C code to a header of the checkout.
    let sample = project(Some(TABLE), |dir| {
        let more = format!("CC = 'cc -I{}'\n", dir.join("include").display());
        write(dir, "fastgate.toml", &config("", &more));
        write(dir, "include/pwd.h", "#include_next <pwd.h>\n");
        write(dir, "b/b_test.go", USER_TEST);
    });
    ran(&sample);
    ran(&sample);
    sample.write("include/pwd.h", "#error changed\n");
    // Go's build cache does not see the header either, so the run passes on the old build.
    ran(&sample);
}
