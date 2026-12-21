//! A project right after `fastgate config migrate`, before its moves are staged.

use super::{Project, migrate, old_project};
use crate::common::write;

/// Migrate deletes `.fastgate/.fastignore` from disk. Until that deletion is staged the file is
/// still in Git's index, but the working tree is the truth, so `fastgate check` reads it as gone.
#[test]
fn a_moved_ignore_file_is_gone_before_its_deletion_is_staged() {
    let project = old_project();
    let root = project.dir.path();
    write(root, ".fastgate/.fastignore", "/logs/\n");
    project.git(&["add", "-A"]);
    let (doc, code, _) = migrate(&project, &[]);
    assert_eq!(code, Some(0), "{doc}");
    assert!(!root.join(".fastgate/.fastignore").exists(), "{doc}");
    assert!(root.join(".fastignore").exists(), "{doc}");
    let out = project.run(&["check"], &[("FASTGATE_GUARD", "off")]);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!said.contains("FG2054"), "{said}");
    assert_eq!(out.status.code(), Some(0), "{said}");
}

const DATABASE: &str = "[general]\nmin-version = \"0.4.2\"\n\n[database.orders]\n\
    image = \"postgres:19.0-alpine\"\nschemas = [\"app\"]\ninputs = [\"m.sql\"]\n\
    build-template = [\"sh\", \"m.sh\"]\n";
const TARGET: &str = "paths = [\"**\"]\n\n[target.files]\nrunner = \"command\"\n\
    command = [\"true\"]\ndatabase = \"orders\"\n";

/// A project whose one target takes a database of its own.
fn with_database() -> Project {
    let project = old_project();
    let root = project.dir.path();
    let _ = migrate(&project, &[]);
    std::fs::remove_dir_all(root.join(".fastgate")).unwrap();
    write(root, "fastgate.toml", DATABASE);
    write(root, ".fastgate/boundaries/all.toml", TARGET);
    write(root, ".fastgate/boundaries/.DS_Store", "no boundary");
    project
}

#[test]
fn a_preview_of_the_databases_writes_nothing() {
    let project = with_database();
    let root = project.dir.path();
    let (doc, code, _) = migrate(&project, &["--databases"]);
    assert_eq!(code, Some(0), "{doc}");
    assert_eq!(doc["dry_run"], true, "{doc}");
    let files = doc["files"].as_array().unwrap();
    assert_eq!(files.len(), 4, "{doc}");
    assert!(files.iter().all(|file| file["written"] == false), "{doc}");
    assert!(!root.join(".fastgate/resources").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("fastgate.toml")).unwrap(),
        DATABASE
    );
    let (doc, code, _) = migrate(&project, &["--databases", "--check"]);
    assert_eq!(code, Some(1), "{doc}");
}

/// The preview leaves a project alone that first needs the ordinary conversion, or whose folder,
/// resources or local file would get in the way.
#[test]
fn a_database_preview_names_what_stands_in_its_way() {
    let old = old_project();
    let (doc, code, _) = migrate(&old, &["--databases"]);
    assert_eq!(code, Some(2), "{doc}");
    assert!(
        doc.to_string()
            .contains("run `fastgate config migrate` first"),
        "{doc}"
    );

    let project = with_database();
    let root = project.dir.path();
    let home = root.join(".fastgate");
    let own = [("FASTGATE_HOME", home.to_str().unwrap())];
    let out = project.run(&["config", "migrate", "--databases", "--json"], &own);
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(2), "{said}");
    assert!(said.contains("fastgate's own home"), "{said}");

    write(
        root,
        ".fastgate/resources/shared/orders.yaml",
        "inputs: []\n",
    );
    let (doc, code, _) = migrate(&project, &["--databases"]);
    assert_eq!(code, Some(2), "{doc}");
    assert!(doc.to_string().contains("is there already"), "{doc}");
    std::fs::remove_dir_all(root.join(".fastgate/resources")).unwrap();
    write(
        root,
        "fastgate.local.toml",
        "[target.files]\ndatabase = \"orders\"\n",
    );
    let (doc, code, _) = migrate(&project, &["--databases"]);
    assert_eq!(code, Some(2), "{doc}");
    assert!(doc.to_string().contains("names a database"), "{doc}");
}
