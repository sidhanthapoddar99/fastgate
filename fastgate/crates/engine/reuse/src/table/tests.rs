use super::{Language, Selector, Table};
use std::path::Path;

fn parse(text: &str) -> Result<Table, Vec<String>> {
    Table::parse(text, Path::new("/p/.fastgate/reads.toml"))
        .map_err(|faults| faults.into_iter().map(|fault| fault.cause).collect())
}

#[test]
fn a_table_holds_each_language_s_programs_with_what_they_read_and_look_for() {
    let table = parse(
        r#"
[rust]
"mdtest" = ["crates/linter/resources/**"]
"cli --test integration" = { reads = ["docs/**"], looks = [".git", "pyproject.toml"] }
"*" = { looks = [".insta.yaml"] }

[go]
"example.test/m/store" = ["testdata/shared/**"]
"#,
    )
    .expect("a table");
    let rust = table.section(Language::Rust).expect("a rust section");
    let programs: Vec<_> = rust
        .entries()
        .iter()
        .map(|it| it.program.to_string())
        .collect();
    assert_eq!(programs, ["*", "cli --test integration", "mdtest"]);
    let reads: Vec<_> = rust.reads().collect();
    assert_eq!(reads, ["docs/**", "crates/linter/resources/**"]);
    let looks: Vec<_> = rust.looks().collect();
    assert_eq!(looks, [".insta.yaml", ".git", "pyproject.toml"]);
    assert!(!rust.reads_everything());
    assert!(table.section(Language::Go).is_some());
    assert!(table.section(Language::Cmake).is_none());
}

#[test]
fn a_rust_entry_names_a_package_or_one_of_its_programs() {
    let table = parse(
        "[rust]\n\"a\" = [\"x\"]\n\"b --lib\" = [\"x\"]\n\"c --test t\" = [\"x\"]\n\"d --bin e\" = [\"x\"]\n",
    )
    .expect("a table");
    let rust = table.section(Language::Rust).expect("rust");
    let selectors: Vec<_> = rust.entries().iter().map(|it| it.program.clone()).collect();
    assert_eq!(selectors[0], Selector::Package("a".into()));
    assert!(selectors[1].selects("b", "lib"));
    assert!(!selectors[1].selects("b", "test/t"));
    assert!(selectors[2].selects("c", "test/t"));
    assert!(selectors[3].selects("d", "bin/e"));
    assert!(selectors[0].selects("a", "test/anything"));
}

#[test]
fn what_the_table_cannot_promise_is_an_error() {
    let cases = [
        ("[unknown]\n\"a\" = [\"x\"]\n", "is no language"),
        ("[rust]\n\"a --tests\" = [\"x\"]\n", "names no program"),
        ("[rust]\n\"a b\" = [\"x\"]\n", "names no program"),
        ("[go]\n\"a --test b\" = [\"x\"]\n", "names no program"),
        (
            "[rust]\n\"a\" = [\"../outside/**\"]\n",
            "below the project's folder",
        ),
        (
            "[rust]\n\"a\" = [\"/etc/**\"]\n",
            "below the project's folder",
        ),
        (
            "[rust]\n\"a\" = [\"./docs/**\"]\n",
            "below the project's folder",
        ),
        ("[rust]\n\"a\" = [\"docs/[\"]\n", "is no glob"),
        (
            "[rust]\n\"a\" = { looks = [\"*.toml\"] }\n",
            "names plain paths",
        ),
        (
            "[rust]\n\"a\" = { reads = [\"x\"], writes = [\"y\"] }\n",
            "is no key",
        ),
        ("[rust]\n\"a\" = \"docs/**\"\n", "a list of globs"),
        ("[rust]\n\"a\" = [1]\n", "a list of strings"),
        ("rust = 1\n", "a table of programs"),
        ("[rust\n", ""),
    ];
    for (text, cause) in cases {
        let faults = parse(text).expect_err(text);
        assert!(
            faults.iter().any(|fault| fault.contains(cause)),
            "{text}: {faults:?}"
        );
    }
}

#[test]
fn a_program_that_may_read_anything_widens_to_everything() {
    let table = parse("[rust]\n\"tool\" = [\"**\"]\n").expect("a table");
    assert!(
        table
            .section(Language::Rust)
            .expect("rust")
            .reads_everything()
    );
}

#[test]
fn the_digest_follows_what_the_table_says_and_not_its_layout() {
    let digest = |text: &str| {
        parse(text)
            .expect(text)
            .section(Language::Rust)
            .expect("rust")
            .digest()
    };
    let one = digest("[rust]\n\"a\" = [\"x/**\"]\n");
    assert_eq!(
        one,
        digest("[rust]\n# a comment\n\"a\"   =   [ \"x/**\" ]\n")
    );
    assert_ne!(one, digest("[rust]\n\"a\" = [\"y/**\"]\n"));
    let read = digest("[rust]\n\"a\" = [\"x\"]\n");
    assert_ne!(read, digest("[rust]\n\"a\" = { looks = [\"x\"] }\n"));
    assert_ne!(one, digest("[rust]\n\"b\" = [\"x/**\"]\n"));
}

#[test]
fn a_project_without_a_table_has_none_and_an_unreadable_one_is_an_error() {
    let folder = tempfile::tempdir().expect("folder");
    assert_eq!(Table::load(folder.path()).expect("no table"), None);
    std::fs::create_dir(folder.path().join(".fastgate")).expect(".fastgate");
    std::fs::write(folder.path().join(super::FILE), [0xff, 0xfe]).expect("table");
    assert!(Table::load(folder.path()).is_err());
    std::fs::write(folder.path().join(super::FILE), "[rust]\n\"a\" = [\"x\"]\n").expect("table");
    assert!(Table::load(folder.path()).expect("a table").is_some());
}

#[test]
fn a_glob_that_matches_no_tracked_file_and_no_file_on_disk_is_an_error() {
    let folder = tempfile::tempdir().expect("folder");
    let write = |path: &str| {
        let path = folder.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        std::fs::write(path, "").expect("a file");
    };
    // Build output that Git ignores, and a folder whose files of one kind moved away.
    write("web/dist/js/app.js");
    write("moved/a.csv");
    std::fs::create_dir_all(folder.path().join("empty/dist")).expect("an empty folder");
    let globs = [
        "data/**",
        "docs",
        "gone/*.txt",
        "web/dist/**",
        "moved/*.json",
        "empty/dist/**",
    ];
    let list = globs.map(|glob| format!("\"{glob}\"")).join(", ");
    let table = parse(&format!("[rust]\n\"a\" = [{list}]\n")).expect("a table");
    let tracked = ["data/x.txt".to_owned(), "docs/a/b.md".to_owned()];
    let faults: Vec<_> = table.unmatched(folder.path(), &tracked);
    let faults: Vec<_> = faults.into_iter().map(|it| it.cause).collect();
    assert_eq!(faults.len(), 3, "{faults:?}");
    for glob in ["gone/*.txt", "moved/*.json", "empty/dist/**"] {
        let said = format!("`{glob}` matches no file");
        assert!(faults.iter().any(|it| it.contains(&said)), "{faults:?}");
    }
}

#[test]
fn a_cmake_table_names_what_its_configure_starts_read() {
    let table = parse("[cmake]\n\"(configure)\" = { reads = [\"scripts\"], looks = [\"a.h\"] }\n\"t\" = [\"x\"]\n")
        .expect("a table");
    let cmake = table.section(Language::Cmake).expect("a cmake section");
    let configure = cmake.configure().expect("the configure entry");
    assert_eq!(
        (configure.reads.clone(), configure.looks.clone()),
        (vec!["scripts".to_owned()], vec!["a.h".to_owned()])
    );
    let globs = super::Globs::new(&configure.reads).expect("globs");
    assert!(globs.matches("scripts/gen.py") && globs.matches("scripts/a/b.txt"));
    assert!(!globs.matches("src/scripts.c"));
    assert!(
        parse("[cmake]\n\"t\" = [\"x\"]\n")
            .expect("a table")
            .section(Language::Cmake)
            .expect("cmake")
            .configure()
            .is_none()
    );
}

/// fastgate never walks into `.git`, so a configure glob there would promise what it cannot see.
#[test]
fn a_configure_glob_below_git_is_an_error() {
    for glob in [".git/HEAD", "framework/.git/**", ".git"] {
        let text = format!("[cmake]\n\"(configure)\" = [\"{glob}\"]\n");
        let faults = parse(&text).expect_err(glob);
        assert!(
            faults.iter().any(|fault| fault.contains(".git")),
            "{faults:?}"
        );
    }
    // A look at `.git` sees only whether it is there, which fastgate can tell.
    assert!(parse("[cmake]\n\"(configure)\" = { looks = [\".git\"] }\n").is_ok());
}

#[test]
fn a_glob_reaches_the_folders_on_its_way_and_below_its_fixed_part() {
    let globs =
        super::Globs::new(&["scripts/**", "include/psa/crypto_*.h", "**/gen.py"]).expect("globs");
    for path in [
        "scripts",
        "scripts/lib",
        "include",
        "include/psa",
        "anything/at/all",
    ] {
        assert!(globs.reaches(path), "{path}");
    }
    let narrow = super::Globs::new(&["scripts/**", "include/psa/crypto_*.h"]).expect("globs");
    for path in ["library", "include/mbedtls", "scriptsx", "tests/scripts"] {
        assert!(!narrow.reaches(path), "{path}");
    }
}

/// The checkout's index lists a submodule as one entry, so a glob into it is judged by nothing
/// the index can say, while a glob beside it still is.
#[test]
fn a_glob_into_a_submodule_is_no_error() {
    let folder = tempfile::tempdir().expect("a folder");
    std::fs::create_dir_all(folder.path().join("framework/scripts")).expect("a submodule");
    std::fs::write(folder.path().join("frame.txt"), "").expect("a file");
    let text = "[cmake]\n\"(configure)\" = [\"framework/scripts/**\", \"frame/**\"]\n";
    let table = parse(text).expect("a table");
    let tracked = ["framework".to_owned(), "frame.txt".to_owned()];
    let faults: Vec<_> = table
        .unmatched(folder.path(), &tracked)
        .into_iter()
        .map(|it| it.cause)
        .collect();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].contains("`frame/**`"), "{faults:?}");
}
