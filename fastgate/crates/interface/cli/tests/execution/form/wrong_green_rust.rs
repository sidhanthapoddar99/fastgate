//! A file that Rust code takes in as it is compiled, from outside the packages that count.

use super::Project;
use super::wrong_green::{ALL, each_edit_is_seen};
use crate::common::cargo::generate_lockfile;
use crate::limits::RUN_MEMORY;

fn manifest(name: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
}

#[test]
fn an_edit_of_a_file_that_code_includes_brings_its_checks_back() {
    let text = "include_str!(\"../../../data/word\").trim()";
    let lib = format!("#[test]\nfn word() {{\n    assert_eq!({text}, \"ok\");\n}}\n");
    let main = format!("fn main() {{\n    println!(\"{{}}\", {text});\n}}\n");
    let mut project = Project::new(&[
        (".fastgate/fastgate.yaml", ALL),
        (
            ".fastgate/boundaries/a.yaml",
            "paths: [crates/a/**]\nlanguage: rust\nlint: false\nformat: false\n\
             typecheck: false\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: [grep, -qx, ok, out/made], reads: [], recipes: [gen] }\n",
        ),
        (
            ".fastgate/recipes/gen.yaml",
            "language: rust\npackages: [tool]\nwrites: [out/**]\n\
             run: [sh, -c, 'mkdir -p out && cargo run -q --offline -p tool > out/made']\n",
        ),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n",
        ),
        ("crates/a/Cargo.toml", &manifest("a")),
        ("crates/a/src/lib.rs", &lib),
        ("crates/tool/Cargo.toml", &manifest("tool")),
        ("crates/tool/src/main.rs", &main),
        ("api/code", "1"),
        ("data/word", "ok\n"),
        (".gitignore", "target\nout\n"),
    ]);
    generate_lockfile(project.root());
    project.commit("the lock file");
    project.env.push(RUN_MEMORY);
    let red: &[&str] = &["a.unit", "api.t"];
    each_edit_is_seen(&project, &[("a file", "data/word", "bad\n", red)]);
}

#[test]
fn each_group_builds_the_package_at_its_own_root() {
    let groups = "language: rust\npaths: [scripts/check]\nuses: [code]\nwhen: asked\ntest:\n  \
                  one: { root: apps/one, packages: [sample], programs: [lib] }\n  \
                  two: { root: apps/two, packages: [sample], programs: [lib] }\n";
    let mut project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/soak.yaml", groups),
        (".fastgate/boundaries/code.yaml", "paths: [apps/**]\n"),
        ("scripts/check", ""),
        ("apps/one/Cargo.toml", &super::package("sample")),
        ("apps/two/Cargo.toml", &super::package("sample")),
        ("apps/one/Cargo.lock", &super::lock("sample")),
        ("apps/two/Cargo.lock", &super::lock("sample")),
        ("apps/one/src/lib.rs", "#[test] fn first() {}\n"),
        ("apps/two/src/lib.rs", "#[test] fn second() {}\n"),
    ]);
    project.env.push(RUN_MEMORY);
    let (explain, exit) = project.ask(&["config", "explain", "soak.one.root"]);
    assert_eq!(exit, 0, "{explain:#}");
    assert_eq!(explain["value"], "apps/one", "{explain:#}");
    let run = ["run", "soak.one", "soak.two"];
    let (doc, exit) = project.ask(&run);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc:#}");
    let (doc, exit) = project.ask(&run);
    assert_eq!(exit, 0, "{doc:#}");
    crate::common::assert_reused(&doc, &run[1..]);
    project.write("apps/two/src/lib.rs", "#[test] fn second() { panic!() }\n");
    let (doc, exit) = project.ask(&run);
    assert_eq!(exit, 1, "{doc:#}");
    let second = crate::common::target(&doc, "soak.two");
    assert_eq!(second["status"], "failed", "{doc:#}");
}
