use super::{Rewrites, rewrites};
use std::path::{Path, PathBuf};

/// The offer for `files` where Git lists nothing beside them.
fn offered(prefix: &str, files: &[&str], more: usize) -> Option<Rewrites> {
    offered_beside(prefix, files, more, &[])
}

/// The offer for `files` where Git also lists `listed`, relative to the project's folder.
fn offered_beside(prefix: &str, files: &[&str], more: usize, listed: &[&str]) -> Option<Rewrites> {
    let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
    let listed = || Some(listed.iter().map(|name| (*name).to_owned()).collect());
    rewrites(
        Path::new(prefix),
        files.iter().map(PathBuf::as_path),
        more,
        listed,
    )
}

fn quoted(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    names.join(", ")
}

#[test]
fn one_file_is_named_exactly_and_its_folder_offered_only_when_nothing_else_lies_below() {
    let hint = offered("", &["data/input.txt"], 0).expect("a line");
    assert_eq!(hint.line, "rewrites = [\"data/input.txt\"]");
    assert_eq!(
        hint.note.as_deref(),
        Some("A glob such as `data/**` is accepted too")
    );
    let hint = offered_beside("", &["data/input.txt"], 0, &["data/deep/kept.txt"]);
    assert_eq!(hint.expect("a line").note, None);
}

#[test]
fn a_few_files_are_each_named_exactly_wherever_they_lie() {
    let files = [
        "app/types/b.d.ts",
        "app/types/a.d.ts",
        "app/types/c.d.ts",
        "lib/only.d.ts",
        // Outside the project's folder, where no line of its config can name it.
        "other/x.d.ts",
    ];
    let hint = offered("app", &files, 0).expect("a line");
    assert_eq!(
        hint.line,
        "rewrites = [\"types/a.d.ts\", \"types/b.d.ts\", \"types/c.d.ts\"]"
    );
    let hint = offered("", &files, 0).expect("a line");
    assert_eq!(
        hint.line,
        "rewrites = [\"app/types/a.d.ts\", \"app/types/b.d.ts\", \"app/types/c.d.ts\", \
         \"lib/only.d.ts\", \"other/x.d.ts\"]"
    );
    assert_eq!(
        hint.note.as_deref(),
        Some("A glob such as `app/types/**` is accepted too")
    );
}

#[test]
fn files_at_the_project_s_top_are_each_named_and_offer_no_wider_glob() {
    let unasked = || -> Option<Vec<String>> { panic!("no folder to judge, so no listing") };
    let files = [Path::new("b.txt"), Path::new("a.txt")];
    let hint = rewrites(Path::new(""), files, 0, unasked).expect("a line");
    assert_eq!(hint.line, "rewrites = [\"a.txt\", \"b.txt\"]");
    assert_eq!(hint.note, None);
    let hint = offered("", &["a.txt", "b.txt", "gen/x", "gen/y"], 0).expect("a line");
    assert_eq!(
        hint.line,
        "rewrites = [\"a.txt\", \"b.txt\", \"gen/x\", \"gen/y\"]"
    );
}

#[test]
fn seed_files_beside_other_listed_files_are_named_exactly_with_no_wider_glob() {
    let files = [
        "framework/data_files/c_seed",
        "framework/data_files/a_seed",
        "framework/data_files/b_seed",
    ];
    let listed = ["framework/data_files/hash_file_1", "README.md"];
    let hint = offered_beside("", &files, 0, &listed).expect("a line");
    assert_eq!(
        hint.line,
        "rewrites = [\"framework/data_files/a_seed\", \"framework/data_files/b_seed\", \
         \"framework/data_files/c_seed\"]"
    );
    assert_eq!(hint.note, None);
}

#[test]
fn many_files_fold_into_their_folder_only_where_git_lists_nothing_else_in_it() {
    let names: Vec<String> = (0..9).map(|n| format!("gen/f{n}")).collect();
    let files: Vec<&str> = names.iter().map(String::as_str).collect();
    let hint = offered_beside("", &files, 0, &["src/main.ts"]).expect("a line");
    assert_eq!(hint.line, "rewrites = [\"gen/*\"]");
    assert_eq!(
        hint.note.as_deref(),
        Some("A glob such as `gen/**` is accepted too")
    );
    let hint = offered_beside("", &files, 0, &["gen/kept.txt"]).expect("a line");
    let line = format!("rewrites = [{}]  # and 1 more file", quoted(&names[..8]));
    assert_eq!(hint.line, line);
    assert_eq!(hint.note, None);
    // A file deeper down leaves the folder's own files to fold, but not everything below it.
    let hint = offered_beside("", &files, 0, &["gen/deep/kept.txt"]).expect("a line");
    assert_eq!(hint.line, "rewrites = [\"gen/*\"]");
    assert_eq!(hint.note, None);
}

#[test]
fn a_few_files_in_a_folder_git_ignores_are_named_exactly_and_offer_the_folder() {
    let files = ["app/types/a.d.ts", "app/types/b.d.ts"];
    let hint = offered_beside("", &files, 0, &["app/main.ts", "package.json"]).expect("a line");
    assert_eq!(
        hint.line,
        "rewrites = [\"app/types/a.d.ts\", \"app/types/b.d.ts\"]"
    );
    assert_eq!(
        hint.note.as_deref(),
        Some("A glob such as `app/types/**` is accepted too")
    );
}

#[test]
fn without_a_listing_nothing_folds_and_no_folder_is_offered() {
    let names: Vec<String> = (0..9).map(|n| format!("gen/f{n}")).collect();
    let files: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
    let files = files.iter().map(PathBuf::as_path);
    let hint = rewrites(Path::new(""), files, 0, || None).expect("a line");
    let line = format!("rewrites = [{}]  # and 1 more file", quoted(&names[..8]));
    assert_eq!(hint.line, line);
    assert_eq!(hint.note, None);
}

#[test]
fn past_the_bound_the_line_counts_the_folders_and_files_it_leaves_out() {
    let files: Vec<String> = (0..11).map(|n| format!("f{n:02}/one.txt")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let hint = offered("", &files, 5).expect("a line");
    let named: Vec<String> = (0..8).map(|n| format!("f{n:02}/one.txt")).collect();
    let line = format!("rewrites = [{}]  # and 8 more files", quoted(&named));
    assert_eq!(hint.line, line);
    let hint = offered("", &files[..9], 1).expect("a line");
    assert!(hint.line.ends_with("  # and 2 more files"), "{}", hint.line);
    let pairs: Vec<String> = (0..9)
        .flat_map(|n| [format!("g{n}/a"), format!("g{n}/b")])
        .collect();
    let pairs: Vec<&str> = pairs.iter().map(String::as_str).collect();
    let hint = offered("", &pairs, 2).expect("a line");
    assert!(
        hint.line
            .ends_with("\"g7/*\"]  # and 1 more folder and 2 more files"),
        "{}",
        hint.line
    );
}

#[test]
fn no_file_in_the_project_offers_no_line() {
    assert_eq!(offered("app", &["other/x.txt"], 0), None);
    assert_eq!(offered("", &[], 3), None);
}
