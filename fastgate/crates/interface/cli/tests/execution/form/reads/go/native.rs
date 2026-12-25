//! Go packages built with C code, and the compilers and the `go` program that a pass rests on.

use super::{FILE, Project, broke, config, kept, project, ran};
use std::path::Path;

/// Package `c` takes `V` from a header outside its folder, through a cgo flag that no tool names.
fn with_cgo(project: &Project) {
    project.write("include/v.h", "#define V 1\n");
    let code = "package c\n// #cgo CFLAGS: -I${SRCDIR}/../include\n// #include \"v.h\"\n\
                import \"C\"\nfunc V() int { return int(C.V) }\n";
    project.write("c/c.go", code);
    let test = "package c\nimport \"testing\"\nfunc TestV(t *testing.T) { if V() != 1 { t.Fatal(V()) } }\n";
    project.write("c/c_test.go", test);
}

#[test]
fn a_cgo_package_keeps_no_pass_though_reads_names_its_header() {
    // Go's build cache does not see a header outside the package's folder, so nothing can say when
    // the package's build is fresh.
    let project = project(|project| {
        with_cgo(project);
        let config = config("", "").replace("[data/**]", "[data/**, include/**]");
        project.write(FILE, &config);
    });
    ran(&project);
    ran(&project);
}

#[test]
fn a_released_cgo_package_keeps_no_pass() {
    let project = project(|project| {
        let include = project.root().join("include");
        let flags = format!("  CGO_CFLAGS: '-I{}'\n", include.display());
        project.write(FILE, &config("", &flags));
        project.write("include/project_value.h", "#define PROJECT_VALUE 1\n");
        let module = "module example.test/m\n\ngo 1.24\n\nrequire example.test/dep v1.0.0\n";
        project.write("go.mod", module);
        let list = "# example.test/dep v1.0.0\n## explicit; go 1.24\nexample.test/dep\n";
        project.write("vendor/modules.txt", list);
        let dep = "package dep\n// #include <project_value.h>\nimport \"C\"\n\
                   func Value() int { return int(C.PROJECT_VALUE) }\n";
        project.write("vendor/example.test/dep/dep.go", dep);
        let test = "package b\nimport (\"testing\"; \"example.test/dep\")\n\
                    func TestValue(t *testing.T) { if dep.Value() != 1 { t.Fatal(dep.Value()) } }\n";
        project.write("b/b_test.go", test);
    });
    ran(&project);
    ran(&project);
    project.write("include/project_value.h", "#error changed\n");
    // Go's build cache does not see the header either, so the run passes on the old build. What
    // counts here is that no pass answers for it.
    ran(&project);
}

#[cfg(target_os = "linux")]
#[test]
fn a_c_compiler_of_the_checkout_keeps_no_pass_where_go_s_own_c_code_builds_with_it() {
    // A script of the checkout can pass the compiler any include path.
    let project = project(|project| {
        let more = format!("  CC: mycc\n{}", search(&[&project.root().join("tools")]));
        project.write(FILE, &config("", &more));
        executable(project.root(), "tools/mycc", "#!/bin/sh\nexec cc \"$@\"\n");
        project.write("b/b_test.go", USER_TEST);
    });
    ran(&project);
    ran(&project);
}

/// Package `b`'s test, which `os/user` builds with Go's own C code on Linux.
#[cfg(target_os = "linux")]
const USER_TEST: &str = "package b\nimport (\"os/user\"; \"testing\")\n\
    func TestUser(t *testing.T) { if _, err := user.Current(); err != nil { t.Fatal(err) } }\n";

/// The line of `env` that puts `folders` before the others in `PATH`.
fn search(folders: &[&Path]) -> String {
    let own = std::env::var_os("PATH").expect("a PATH");
    let own = std::env::split_paths(&own);
    let all = folders.iter().map(|folder| folder.to_path_buf()).chain(own);
    let all = std::env::join_paths(all).expect("plain folders");
    format!("  PATH: '{}'\n", all.to_str().expect("a plain path"))
}

fn executable(folder: &Path, path: &str, text: &str) {
    let path = folder.join(path);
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
    let project = project(|project| {
        project.write(FILE, &config("", &search(&[&first, &second])));
        project.write("b/b_test.go", USER_TEST);
    });
    crate::common::write(tools.path(), "first/gcc", "not a program\n");
    executable(
        tools.path(),
        "second/gcc",
        &wrapper(&format!("exec '{}' \"$@\"", real.trim())),
    );
    ran(&project);
    kept(&project);
    let refuses = "echo 'the stand-in compiler refuses' >&2\nexit 1";
    executable(tools.path(), "second/gcc", &wrapper(refuses));
    broke(&project, "the stand-in compiler refuses");
}

#[test]
fn the_go_program_on_the_path_counts_by_content() {
    let out = std::process::Command::new("go")
        .args(["env", "GOROOT"])
        .output();
    let root = String::from_utf8(out.expect("go runs").stdout).unwrap();
    let go = Path::new(root.trim()).join("bin/go");
    let shim = |tests: &str| format!("#!/bin/sh\n{tests}exec '{}' \"$@\"\n", go.display());
    let project = project(|project| {
        let more = search(&[&project.root().join("tools")]);
        project.write(FILE, &config("", &more));
        executable(project.root(), "tools/go", &shim(""));
    });
    ran(&project);
    kept(&project);
    let refuses = "[ \"$1\" = test ] && { echo 'the stand-in go refuses' >&2; exit 3; }\n";
    project.write("tools/go", &shim(refuses));
    broke(&project, "the stand-in go refuses");
}

#[cfg(target_os = "linux")]
#[test]
fn go_s_own_c_code_under_a_compiler_setting_with_arguments_keeps_no_pass() {
    // `-I` in `CC` leads `os/user`'s C code to a header of the checkout.
    let project = project(|project| {
        let include = project.root().join("include");
        let more = format!("  CC: 'cc -I{}'\n", include.display());
        project.write(FILE, &config("", &more));
        project.write("include/pwd.h", "#include_next <pwd.h>\n");
        project.write("b/b_test.go", USER_TEST);
    });
    ran(&project);
    ran(&project);
    project.write("include/pwd.h", "#error changed\n");
    // Go's build cache does not see the header either, so the run passes on the old build.
    ran(&project);
}
