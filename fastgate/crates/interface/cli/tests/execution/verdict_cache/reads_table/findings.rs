//! Each way an edit could keep a Rust pass that a fresh run would not give, under a reads table
//! that names the test inputs. A link counts by its text, and the files Git lists behind it count
//! for the target that reaches it.

use super::{READS_DATA, TABLE, fails_with, kept, package, project_with, ran, run};
use crate::common::Sample;
use std::fs;
use std::path::Path;

/// A statement for package `a`'s test that fails unless the file at `path` says `ok`.
fn reads_ok(path: &str) -> String {
    format!(
        "assert_eq!(std::fs::read_to_string(format!(\"{{root}}/{path}\")).unwrap().trim(), \"ok\");"
    )
}

fn write(dir: &Path, path: &str, text: &str) {
    crate::common::write(dir, path, text);
}

fn ignore(dir: &Path, line: &str) {
    let path = dir.join(".gitignore");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(path, format!("{text}{line}\n")).unwrap();
}

#[cfg(unix)]
fn link(dir: &Path, path: &str, to: &str) {
    std::os::unix::fs::symlink(to, dir.join(path)).unwrap();
}

/// After an edit that breaks package `a`'s test, a run starts that test and fails.
fn breaks_a(sample: &Sample) {
    let (exit, report, counts) = run(sample);
    assert_eq!(
        counts[0], 1,
        "a pass was kept after an edit its test reads: {report}"
    );
    assert_ne!(exit, 0, "{report}");
}

#[test]
fn a_git_ignored_file_the_table_names_counts_by_content() {
    let table = "[rust]\n\"a\" = [\"data/**\", \"fixtures/**\"]\n";
    let sample = project_with(Some(table), |dir| {
        ignore(dir, "/fixtures/");
        write(dir, "fixtures/gen.json", "ok\n");
        let body = format!("{READS_DATA}\n    {}", reads_ok("fixtures/gen.json"));
        package(dir, "a", "", &body);
    });
    ran(&sample);
    kept(&sample);
    sample.write("fixtures/gen.json", "bad\n");
    breaks_a(&sample);
}

#[test]
fn a_git_ignored_file_the_table_names_counts_while_the_table_narrows_nothing() {
    let table = "[rust]\n\"a\" = [\"data/**\", \"fixtures/**\"]\n";
    let sample = project_with(Some(table), |dir| {
        ignore(dir, "/fixtures/gen.json");
        write(dir, "fixtures/gen.json", "ok\n");
        write(dir, "fixtures/anchor.json", "{}\n");
        write(dir, "docs/example.txt", "ok\n");
        // The doctests run, which leaves them unlisted.
        let config =
            "include = ['docs/example.txt']\n[target.rust]\nrunner = 'rust'\nbudget = '30s'\n";
        crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
        let block = "/// ```\n/// assert_eq!(std::fs::read_to_string(\"../../docs/example.txt\").unwrap().trim(), \"ok\");\n/// ```\npub fn shared() {}";
        let body = format!("{READS_DATA}\n    {}", reads_ok("fixtures/gen.json"));
        package(dir, "a", block, &body);
    });
    ran(&sample);
    kept(&sample);
    sample.write("fixtures/gen.json", "bad\n");
    breaks_a(&sample);
}

#[test]
fn a_git_ignored_file_the_target_includes_counts_by_content() {
    let sample = project_with(Some(TABLE), |dir| {
        ignore(dir, "/generated/");
        write(dir, "generated/schema.json", "ok\n");
        let config = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
                      reads = ['generated/schema.json']\n";
        crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
        let body = format!("{READS_DATA}\n    {}", reads_ok("generated/schema.json"));
        package(dir, "a", "", &body);
    });
    ran(&sample);
    kept(&sample);
    sample.write("generated/schema.json", "bad\n");
    breaks_a(&sample);
}

#[test]
fn a_git_ignored_credential_file_the_target_includes_still_counts_by_its_size() {
    // fastgate never opens such a file, and no test here reads it: it counts by size and time.
    let table = "[rust]\n\"a\" = [\"data/**\", \"fixtures/**\"]\n";
    let sample = project_with(Some(table), |dir| {
        ignore(dir, "/fixtures/");
        write(dir, "fixtures/.env.fixture", "one\n");
        let config = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\
                      reads = ['fixtures/.env.fixture']\n";
        crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
    });
    ran(&sample);
    kept(&sample);
    sample.write("fixtures/.env.fixture", "one more\n");
    ran(&sample);
}

#[test]
fn a_git_ignored_table_counts_by_content() {
    let sample = project_with(Some(TABLE), |dir| ignore(dir, "/.fastgate/"));
    ran(&sample);
    kept(&sample);
    sample.write(".fastgate/reads.toml", &format!("{TABLE}# a note\n"));
    ran(&sample);
}

#[cfg(unix)]
#[test]
fn a_tracked_link_counts_the_contents_of_its_in_scope_destination() {
    let sample = project_with(Some(TABLE), |dir| {
        ignore(dir, "/shared_data/");
        write(dir, "shared_data/gen.txt", "ok\n");
        link(dir, "crates/a/shared", "../../shared_data");
        let body = format!("{READS_DATA}\n    {}", reads_ok("crates/a/shared/gen.txt"));
        package(dir, "a", "", &body);
    });
    ran(&sample);
    kept(&sample);
    sample.write("shared_data/gen.txt", "bad\n");
    breaks_a(&sample);
    // The destination is covered. Restoring it recovers the pass.
    sample.write("shared_data/gen.txt", "ok\n");
    kept(&sample);
    sample.write("docs/notes.md", "other notes\n");
    kept(&sample);
}

/// The target's boundary holds its packages, and another one holds `seeds`. Package `a` reads
/// `seeds/value.txt` through a link to its folder, one Git tracks or one in a folder Git ignores.
#[cfg(unix)]
#[test]
fn a_link_to_a_folder_of_another_boundary_counts_what_it_leads_to() {
    let config = "include = ['docs/version.txt']\n[boundary.code]\n\
                  paths = ['crates/**', 'data/**', 'Cargo.toml', 'Cargo.lock']\n\
                  [boundary.seeds]\npaths = ['seeds/**']\n\
                  [target.rust]\nboundary = 'code'\nrunner = 'rust'\nlib = true\nbudget = '30s'\n";
    for at in ["crates/a/shared", "crates/a/gen/shared"] {
        let sample = project_with(Some(TABLE), |dir| {
            crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
            ignore(dir, "/crates/a/gen/");
            write(dir, "seeds/value.txt", "ok\n");
            fs::create_dir_all(dir.join(at).parent().unwrap()).unwrap();
            let up = "../".repeat(at.matches('/').count());
            link(dir, at, &format!("{up}seeds"));
            let body = format!("{READS_DATA}\n    {}", reads_ok(&format!("{at}/value.txt")));
            package(dir, "a", "", &body);
        });
        ran(&sample);
        kept(&sample);
        sample.write("seeds/value.txt", "bad\n");
        breaks_a(&sample);
    }
}

#[cfg(unix)]
#[test]
fn a_git_ignored_link_to_a_folder_inside_a_package_counts_what_it_leads_to() {
    let sample = project_with(Some(TABLE), |dir| {
        ignore(dir, "/crates/a/linked_docs");
        write(dir, "docs/notes.md", "ok\n");
        link(dir, "crates/a/linked_docs", "../../docs");
        let body = format!(
            "{READS_DATA}\n    {}",
            reads_ok("crates/a/linked_docs/notes.md")
        );
        package(dir, "a", "", &body);
    });
    ran(&sample);
    kept(&sample);
    sample.write("docs/notes.md", "bad\n");
    breaks_a(&sample);
}

#[cfg(unix)]
#[test]
fn a_link_to_a_folder_named_like_a_log_file_counts_what_it_leads_to() {
    // The link sits in a folder of the package that Git ignores, and leads to tracked files.
    let sample = project_with(Some(TABLE), |dir| {
        ignore(dir, "/crates/a/gen/");
        write(dir, "seeds/value.txt", "ok\n");
        fs::create_dir_all(dir.join("crates/a/gen")).unwrap();
        link(dir, "crates/a/gen/in.log", "../../../seeds");
        let body = format!(
            "{READS_DATA}\n    {}",
            reads_ok("crates/a/gen/in.log/value.txt")
        );
        package(dir, "a", "", &body);
    });
    ran(&sample);
    kept(&sample);
    sample.write("seeds/value.txt", "bad\n");
    fails_with(&sample, "left: \"bad\"");
}

/// Package `a` reads the tracked `seeds/value.txt` through the link at `link`, which Git ignores
/// as `ignored`, and which leads to `to`. The tracked `other/value.txt` beside it says `bad`.
#[cfg(unix)]
fn reads_through_a_link(ignored: &str, (link, to): (&str, &str)) -> Sample {
    project_with(Some(TABLE), |dir| {
        ignore(dir, ignored);
        write(dir, "seeds/value.txt", "ok\n");
        write(dir, "other/value.txt", "bad\n");
        fs::create_dir_all(dir.join(link).parent().unwrap()).unwrap();
        self::link(dir, link, to);
        let body = format!(
            "{READS_DATA}\n    {}",
            reads_ok(&format!("{link}/value.txt"))
        );
        package(dir, "a", "", &body);
    })
}

#[cfg(unix)]
#[test]
fn a_link_to_a_folder_named_like_a_cache_counts_what_it_leads_to() {
    // Inside a folder Git ignores, and where Git lists the link itself.
    for (ignored, link) in [
        ("/crates/a/gen/", ("crates/a/gen/.cache", "../../../seeds")),
        ("/crates/a/.cache", ("crates/a/.cache", "../../seeds")),
    ] {
        let sample = reads_through_a_link(ignored, link);
        ran(&sample);
        kept(&sample);
        sample.write("seeds/value.txt", "bad\n");
        fails_with(&sample, "left: \"bad\"");
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_a_folder_named_like_a_cache_that_leads_elsewhere_runs_the_target() {
    // Neither folder changes, only the link's text.
    for (ignored, (at, to)) in [
        ("/crates/a/gen/", ("crates/a/gen/.cache", "../../../")),
        ("/crates/a/.cache", ("crates/a/.cache", "../../")),
    ] {
        let sample = reads_through_a_link(ignored, (at, &format!("{to}seeds")));
        ran(&sample);
        kept(&sample);
        let dir = sample.dir.path();
        fs::remove_file(dir.join(at)).unwrap();
        link(dir, at, &format!("{to}other"));
        fails_with(&sample, "left: \"bad\"");
        fails_with(&sample, "left: \"bad\"");
    }
}

#[test]
fn a_cache_folder_still_counts_for_nothing() {
    let sample = project_with(Some(TABLE), |dir| {
        ignore(dir, "/crates/a/gen/");
        write(dir, "crates/a/gen/.cache/state.bin", "one\n");
    });
    ran(&sample);
    kept(&sample);
    sample.write("crates/a/gen/.cache/state.bin", "two\n");
    kept(&sample);
}

#[cfg(unix)]
#[test]
fn a_link_among_the_looks_keeps_no_pass() {
    // Only whether something is at a looked-for path counts, and its kind. A link stays a link
    // while what it leads to comes and goes, so no key can hold it.
    let table = "[rust]\n\"a\" = [\"data/**\"]\n\"*\" = { looks = [\".insta.yaml\"] }\n";
    let sample = project_with(Some(table), |dir| {
        write(dir, "config/insta.yaml", "x\n");
        link(dir, ".insta.yaml", "config/insta.yaml");
        let there = "assert!(std::path::Path::new(&format!(\"{root}/.insta.yaml\")).exists());";
        package(dir, "a", "", &format!("{READS_DATA}\n    {there}"));
    });
    ran(&sample);
    ran(&sample);
    let dir = sample.dir.path();
    fs::remove_file(dir.join(".insta.yaml")).unwrap();
    link(dir, ".insta.yaml", "config/none.yaml");
    breaks_a(&sample);
}

/// A project whose package `a` has a doctest with `assert` around what it includes, and whose
/// target runs the doctests: without `lib`, it runs them too.
fn with_doctest(table: &str, assert: &str) -> Sample {
    project_with(Some(table), |dir| {
        write(dir, "docs/example.txt", "ok\n");
        let config =
            "include = ['docs/example.txt']\n[target.rust]\nrunner = 'rust'\nbudget = '30s'\n";
        crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
        let doc = format!("/// ```\n/// {assert}\n/// ```\npub fn f() {{}}");
        package(dir, "a", &doc, "");
    })
}

#[test]
fn a_doc_example_can_read_a_force_included_file() {
    // rustdoc builds the example with no record of the files it reads. Doctests start in the
    // package's folder.
    let assert =
        r#"assert_eq!(std::fs::read_to_string("../../docs/example.txt").unwrap().trim(), "ok");"#;
    let sample = with_doctest(TABLE, assert);
    ran(&sample);
    kept(&sample);
    sample.write("docs/notes.md", "other notes\n");
    kept(&sample);
    sample.write("docs/example.txt", "bad\n");
    breaks_a(&sample);
}

#[test]
fn a_doctest_can_read_a_force_included_file_through_concat() {
    let assert = r#"assert_eq!(std::fs::read_to_string(concat!("../../docs/", "example.txt")).unwrap().trim(), "ok");"#;
    // An entry for the package cannot say what its docs read, because nothing checks it.
    let table = "[rust]\n\"a\" = [\"docs/example.txt\"]\n\"b\" = [\"docs/included.md\"]\n";
    let sample = with_doctest(table, assert);
    ran(&sample);
    kept(&sample);
    sample.write("docs/notes.md", "other notes\n");
    kept(&sample);
    sample.write("docs/example.txt", "bad\n");
    fails_with(&sample, "left: \"bad\"");
}

/// Package `a` with a build script that reads `docs/version.txt`, outside its folder, and does not
/// tell Cargo: Cargo builds it again only for an edit inside the package.
fn built_from_outside(table: &str) -> Sample {
    project_with(Some(table), |dir| {
        write(dir, "docs/version.txt", "1\n");
        write(
            dir,
            "crates/a/build.rs",
            "fn main() {\n    let version = std::fs::read_to_string(\"../../docs/version.txt\").unwrap();\n    \
             println!(\"cargo:rustc-env=VERSION={}\", version.trim());\n    \
             println!(\"cargo:rerun-if-changed=build.rs\");\n}\n",
        );
        package(dir, "a", "", "assert_eq!(env!(\"VERSION\"), \"1\");");
    })
}

#[test]
fn an_empty_table_entry_does_not_drop_a_build_script_input() {
    let sample = built_from_outside("[rust]\n\"b\" = [\"docs/included.md\"]\n");
    ran(&sample);
    kept(&sample);
    sample.write("docs/version.txt", "2\n");
    ran(&sample);
    // Its entry cannot take a boundary input out of the key.
    sample.write(
        ".fastgate/reads.toml",
        "[rust]\n\"a\" = []\n\"b\" = [\"docs/included.md\"]\n",
    );
    ran(&sample);
    sample.write("docs/version.txt", "3\n");
    ran(&sample);
}

/// What the check's warning about a package with a build script says.
#[test]
fn a_file_only_a_build_script_reads_counts_outside_the_boundary_once_an_entry_names_it() {
    let sample = built_from_outside("[rust]\n\"b\" = [\"docs/included.md\"]\n");
    let dir = sample.dir.path();
    let config = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n";
    crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
    crate::common::commit(dir, "a boundary that leaves the docs out");
    ran(&sample);
    kept(&sample);
    sample.write("docs/version.txt", "2\n");
    kept(&sample);
    let table = "[rust]\n\"a\" = [\"docs/version.txt\"]\n";
    sample.write(".fastgate/reads.toml", table);
    ran(&sample);
    kept(&sample);
    sample.write("docs/version.txt", "3\n");
    ran(&sample);
}

#[test]
fn the_boundary_counts_a_local_proc_macro_input_even_without_an_entry() {
    let sample = project_with(Some("[rust]\n\"a\" = [\"data/**\"]\n"), |dir| {
        write(dir, "docs/version.txt", "1\n");
        write(
            dir,
            "crates/m/Cargo.toml",
            "[package]\nname = 'm'\nversion = '0.1.0'\nedition = '2024'\n\n[lib]\nproc-macro = true\n",
        );
        write(
            dir,
            "crates/m/src/lib.rs",
            "extern crate proc_macro;\nuse proc_macro::TokenStream;\n\n#[proc_macro]\npub fn version(_: TokenStream) -> TokenStream {\n    \
             let text = std::fs::read_to_string(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/version.txt\")).unwrap();\n    \
             format!(\"{:?}\", text.trim()).parse().unwrap()\n}\n",
        );
        package(dir, "a", "", "assert_eq!(m::version!(), \"1\");");
        let manifest = dir.join("crates/a/Cargo.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(
            manifest,
            format!("{text}\n[dependencies]\nm = {{ path = '../m' }}\n"),
        )
        .unwrap();
        write(
            dir,
            "Cargo.toml",
            "[workspace]\nresolver = '3'\nmembers = ['crates/a', 'crates/b', 'crates/m']\n",
        );
        write(
            dir,
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = 'a'\nversion = '0.1.0'\ndependencies = ['m']\n\n\
             [[package]]\nname = 'b'\nversion = '0.1.0'\n\n[[package]]\nname = 'm'\nversion = '0.1.0'\n",
        );
    });
    ran(&sample);
    kept(&sample);
    sample.write("docs/version.txt", "2\n");
    ran(&sample);
}

#[test]
fn the_check_names_a_promise_that_is_missing_and_reads_every_workspace() {
    let sample = built_from_outside("[rust]\n\"c\" = [\"data/**\"]\n\"nobody\" = [\"data/**\"]\n");
    let dir = sample.dir.path();
    write(
        dir,
        "other/Cargo.toml",
        "[workspace]\nresolver = '3'\nmembers = ['c']\n",
    );
    write(
        dir,
        "other/Cargo.lock",
        "version = 4\n\n[[package]]\nname = 'c'\nversion = '0.1.0'\n",
    );
    write(
        dir,
        "other/c/Cargo.toml",
        "[package]\nname = 'c'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write(dir, "other/c/src/lib.rs", "#[test]\nfn c() {}\n");
    let config = "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '30s'\n\n\
                  [target.other]\nrunner = 'rust'\nmanifest = 'other/Cargo.toml'\nlib = true\nbudget = '30s'\n";
    crate::common::write_project(dir.join("fastgate.toml"), config).unwrap();
    crate::common::commit(dir, "a second workspace");
    let out = sample
        .kept_command()
        .args(["check", "--json"])
        .output()
        .expect("the binary runs");
    let (found, exit) = crate::common::document(&out);
    assert_eq!(exit, 2, "{found}");
    let causes: Vec<String> = found["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|it| it["code"] == "FG4016")
        .map(|it| it["cause"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(causes.len(), 2, "{causes:?}");
    assert!(
        causes.iter().any(|it| it.contains("no package `nobody`")),
        "{causes:?}"
    );
    assert!(
        causes
            .iter()
            .any(|it| it.contains("`a` has a build script")),
        "{causes:?}"
    );
}
