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
