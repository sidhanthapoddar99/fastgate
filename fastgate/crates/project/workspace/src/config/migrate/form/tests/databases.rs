//! The words for test databases, which no other part of fastgate reads.

use super::super::{NoteKind, new_home};
use super::{of, project, text};

const TABLE: &str = "[database.main]\nimage = \"postgres:19.0\"\nschemas = [\"app\"]\n\
    inputs = [\"m.sql\"]\nbuild-template = [\"sh\", \"fill.sh\"]\n\
    env = { APP_URL = \"{url}\" }\n";

/// A boundary with one command, and what its lines say before the command.
fn boundary(lines: &str) -> String {
    format!(
        "paths = [\"**\"]\n{lines}\n\
         [target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n"
    )
}

#[test]
fn a_target_waits_for_the_database_that_its_boundary_names() {
    let form = of(&[
        ("fastgate.toml", TABLE),
        (
            ".fastgate/boundaries/all.toml",
            &boundary("database = \"main\""),
        ),
        ("m.sql", ""),
        ("fill.sh", ""),
    ]);
    assert!(!text(&form, ".fastgate/resources/database.yaml").is_empty());
    let all = text(&form, ".fastgate/boundaries/all.yaml");
    assert!(all.contains("resources:"), "{all}");
    assert!(all.contains("database"), "{all}");
    assert!(all.contains("APP_URL:"), "{all}");
}

/// The old config refused such a name when it loaded. The move goes on and says what is left.
#[test]
fn a_name_that_no_table_has_is_left_to_the_person() {
    let form = of(&[
        ("fastgate.toml", TABLE),
        (
            ".fastgate/boundaries/all.toml",
            &boundary("database = \"other\""),
        ),
        ("m.sql", ""),
        ("fill.sh", ""),
    ]);
    let note = form
        .notes
        .iter()
        .find(|note| note.text.contains("`[database.<name>]`"))
        .expect("a note about the name");
    assert_eq!(note.kind, NoteKind::ByHand);
    assert!(note.old.contains("other"), "{}", note.old);
}

/// The reader of the home file knows no `[db]`, and the person still hears where each value went.
#[test]
fn the_server_settings_of_the_home_have_a_note_each() {
    let home = project(&[(
        "fastgate.toml",
        "[test]\nbudget = \"15s\"\n\n[db]\ntmpfs = \"1GiB\"\nidle-stop-minutes = 5\n",
    )]);
    let form = new_home(home.path()).unwrap_or_else(|why| panic!("{why:?}"));
    let kinds = |word: &str| -> Vec<NoteKind> {
        let notes = form.notes.iter().filter(|note| note.old.contains(word));
        notes.map(|note| note.kind).collect()
    };
    assert_eq!(kinds("tmpfs"), [NoteKind::ByHand]);
    assert_eq!(kinds("idle-stop-minutes"), [NoteKind::Dropped]);
}
