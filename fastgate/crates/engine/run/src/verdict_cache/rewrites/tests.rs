use super::{Rewrites, rewrites};
use std::path::{Path, PathBuf};

fn offered(prefix: &str, files: &[&str], more: usize) -> Option<Rewrites> {
    let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
    rewrites(Path::new(prefix), files.iter().map(PathBuf::as_path), more)
}

#[test]
fn one_file_is_named_exactly() {
    let hint = offered("", &["data/input.txt"], 0).expect("a line");
    assert_eq!(hint.line, "rewrites = [\"data/input.txt\"]");
    assert_eq!(
        hint.note.as_deref(),
        Some("A glob such as `data/**` is accepted too")
    );
}

#[test]
fn a_folder_with_several_files_is_named_by_a_glob_and_one_with_a_single_file_by_the_file() {
    let files = [
        "app/types/b.d.ts",
        "app/types/a.d.ts",
        "app/types/c.d.ts",
        "lib/only.d.ts",
        // Outside the project's folder, where no line of its config can name it.
        "other/x.d.ts",
    ];
    let hint = offered("app", &files, 0).expect("a line");
    assert_eq!(hint.line, "rewrites = [\"types/*\"]");
    let hint = offered("", &files, 0).expect("a line");
    assert_eq!(
        hint.line,
        "rewrites = [\"app/types/*\", \"lib/only.d.ts\", \"other/x.d.ts\"]"
    );
    assert_eq!(
        hint.note.as_deref(),
        Some("A glob such as `app/types/**` is accepted too")
    );
}

#[test]
fn files_at_the_project_s_top_are_each_named_and_offer_no_wider_glob() {
    let hint = offered("", &["b.txt", "a.txt"], 0).expect("a line");
    assert_eq!(hint.line, "rewrites = [\"a.txt\", \"b.txt\"]");
    assert_eq!(hint.note, None);
    let hint = offered("", &["a.txt", "b.txt", "gen/x", "gen/y"], 0).expect("a line");
    assert_eq!(hint.line, "rewrites = [\"a.txt\", \"b.txt\", \"gen/*\"]");
}

#[test]
fn past_the_bound_the_line_counts_the_folders_and_files_it_leaves_out() {
    let files: Vec<String> = (0..11).map(|n| format!("f{n:02}/one.txt")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let hint = offered("", &files, 5).expect("a line");
    let named: Vec<String> = (0..8).map(|n| format!("\"f{n:02}/one.txt\"")).collect();
    assert_eq!(
        hint.line,
        format!(
            "rewrites = [{}]  # and 3 more folders and 5 more files",
            named.join(", ")
        )
    );
    let hint = offered("", &files[..9], 1).expect("a line");
    assert!(
        hint.line.ends_with("  # and 1 more folder and 1 more file"),
        "{}",
        hint.line
    );
}

#[test]
fn no_file_in_the_project_offers_no_line() {
    assert_eq!(offered("app", &["other/x.txt"], 0), None);
    assert_eq!(offered("", &[], 3), None);
}
