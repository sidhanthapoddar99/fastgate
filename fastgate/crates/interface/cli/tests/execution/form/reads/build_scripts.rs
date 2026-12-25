//! A file that a build script or a proc macro opens without telling Cargo. No tool names it, so the
//! boundary counts it, or `reads` does when the boundary leaves it out.

use super::{CODE, Project, READS, SILENT, kept, project_with, ran, whole};

/// `docs/version.txt` is a document, so a boundary counts it only with this line in `.fastignore`.
const COUNTED: &str = "!docs/version.txt\n";

/// Reads `docs/version.txt` two folders above, and names only itself to Cargo. So Cargo builds the
/// package again only for an edit inside it.
const SCRIPT: &str = "fn main() {\n    \
     let version = std::fs::read_to_string(\"../../docs/version.txt\").unwrap();\n    \
     println!(\"cargo:rustc-env=VERSION={}\", version.trim());\n    \
     println!(\"cargo:rerun-if-changed=build.rs\");\n}\n";

/// Package `a` with the build script.
fn scripted(project: &Project) {
    project.write("docs/version.txt", "1\n");
    project.write("crates/a/build.rs", SCRIPT);
    project.package("a", "", "assert_eq!(env!(\"VERSION\"), \"1\");");
}

#[test]
fn reads_takes_no_input_of_a_build_script_out_of_the_boundary() {
    let project = project_with(&whole(SILENT), |project| {
        project.write(".fastignore", COUNTED);
        scripted(project);
    });
    ran(&project);
    kept(&project);
    project.write("docs/version.txt", "2\n");
    ran(&project);
    for (reads, version) in [("[docs/included.md]", "3\n"), ("[]", "4\n")] {
        project.write(CODE, &whole(&format!("{SILENT}, reads: {reads}")));
        project.commit("the tests name what they read");
        ran(&project);
        kept(&project);
        project.write("docs/version.txt", version);
        ran(&project);
    }
}

#[test]
fn a_file_that_only_a_build_script_reads_counts_outside_the_boundary_once_reads_names_it() {
    let project = project_with(&whole(SILENT), scripted);
    ran(&project);
    kept(&project);
    project.write("docs/version.txt", "2\n");
    kept(&project);
    project.write(
        CODE,
        &whole(&format!("{SILENT}, reads: [docs/version.txt]")),
    );
    project.commit("the tests name what the build script reads");
    ran(&project);
    kept(&project);
    project.write("docs/version.txt", "3\n");
    ran(&project);
}

/// Writes the workspace with `members`, and `lock` as the packages of its lock file.
fn workspace(project: &Project, members: &str, lock: &[(&str, &str)]) {
    let manifest =
        format!("[workspace]\nresolver = '3'\nmembers = [{members}]\nexclude = ['ext']\n");
    project.write("Cargo.toml", &manifest);
    let package = |(name, more): &(&str, &str)| {
        format!("\n[[package]]\nname = '{name}'\nversion = '0.1.0'\n{more}")
    };
    let packages: String = lock.iter().map(package).collect();
    project.write("Cargo.lock", &format!("version = 4\n{packages}"));
}

const ON_M: (&str, &str) = ("a", "dependencies = ['m']\n");

#[test]
fn the_boundary_counts_what_a_proc_macro_of_the_workspace_reads() {
    let project = project_with(&whole(READS), |project| {
        project.write(".fastignore", COUNTED);
        project.write("docs/version.txt", "1\n");
        project.write(
            "crates/m/Cargo.toml",
            "[package]\nname = 'm'\nversion = '0.1.0'\nedition = '2024'\n\n[lib]\nproc-macro = true\n",
        );
        project.write(
            "crates/m/src/lib.rs",
            "extern crate proc_macro;\nuse proc_macro::TokenStream;\n\n#[proc_macro]\n\
             pub fn version(_: TokenStream) -> TokenStream {\n    \
             let path = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/version.txt\");\n    \
             let text = std::fs::read_to_string(path).unwrap();\n    \
             format!(\"{:?}\", text.trim()).parse().unwrap()\n}\n",
        );
        project.package("a", "", "assert_eq!(m::version!(), \"1\");");
        project.append(
            "crates/a/Cargo.toml",
            "\n[dependencies]\nm = { path = '../m' }\n",
        );
        let members = "'crates/a', 'crates/b', 'crates/m'";
        workspace(project, members, &[ON_M, ("b", ""), ("m", "")]);
    });
    ran(&project);
    kept(&project);
    project.write("docs/version.txt", "2\n");
    ran(&project);
}

/// Package `m` lies outside the workspace, which leaves it out by name.
#[test]
fn the_boundary_counts_what_a_package_outside_the_workspace_reads() {
    let group = format!("{READS}, packages: [a, b]");
    let project = project_with(&whole(&group), |project| {
        project.write(".fastignore", COUNTED);
        project.write("docs/version.txt", "1\n");
        project.write(
            "ext/m/Cargo.toml",
            "[package]\nname = 'm'\nversion = '0.1.0'\nedition = '2024'\n",
        );
        project.write("ext/m/build.rs", SCRIPT);
        project.write(
            "ext/m/src/lib.rs",
            "pub const VERSION: &str = env!(\"VERSION\");\n",
        );
        project.package("a", "", "assert_eq!(m::VERSION, \"1\");");
        let on_m = "\n[dependencies]\nm = { path = '../../ext/m' }\n";
        project.append("crates/a/Cargo.toml", on_m);
        workspace(
            project,
            "'crates/a', 'crates/b'",
            &[ON_M, ("b", ""), ("m", "")],
        );
    });
    ran(&project);
    kept(&project);
    project.write("docs/version.txt", "2\n");
    ran(&project);
}
