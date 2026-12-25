//! A list is one setting, and the tile that counts the settings.

use super::{IN_FORCE, PROJECT, line, on_with};
use crate::catalogue::{Entry, From, Held, Kind, Layer};
use crate::testing::catalogue::story as settings_story;
use crate::testing::story;

/// The story's settings with a command of twelve words in the project's file.
fn with_command() -> crate::catalogue::Catalogue {
    let mut catalogue = settings_story();
    let words = [
        "cargo",
        "nextest",
        "run",
        "--profile",
        "ci",
        "-E",
        "not slow",
        "--jobs",
        "4",
    ];
    let items: Vec<String> = words.iter().map(|w| format!("{w:?}")).collect();
    let core = "/home/dev/projects/fastgate/.worktrees/slot-3/.fastgate/boundaries/core.yaml";
    catalogue.entries.push(Entry {
        key: "core.smoke.run".into(),
        group: "boundary core".into(),
        name: "smoke.run".into(),
        about: "The command.".into(),
        kind: Kind::List,
        default: None,
        files: vec![(Layer::Project, core.into())],
        set: vec![Held {
            value: format!("[{}]", items.join(", ")),
            from: From::Layer(Layer::Project),
            file: format!("{core}:7"),
        }],
        note: None,
        setup: None,
    });
    catalogue
}

#[test]
fn a_list_is_one_setting_and_a_command_reads_as_typed() {
    let all = on_with(with_command(), story(), IN_FORCE, "", (200, 50)).screen(200, 50);
    assert_eq!(all.matches("smoke.run ").count(), 1, "{all}");
    let command = "cargo nextest run --profile ci -E 'not slow' --jobs 4";
    assert!(line(&all, "smoke.run ").contains(command), "{all}");
    let open = on_with(
        with_command(),
        story(),
        IN_FORCE,
        "/ smoke enter enter",
        (80, 50),
    );
    let open = open.screen(80, 50);
    // The pop-up shows the command as typed, not as its file writes it.
    assert!(
        line(&open, "● cargo nextest run").contains("core.yaml:7"),
        "{open}"
    );
}

#[test]
fn the_number_of_settings_set_is_never_cut() {
    for (w, h) in [(80, 24), (120, 40)] {
        let project = on_with(with_command(), story(), PROJECT, "", (w, h)).screen(w, h);
        assert!(project.contains("set here"), "{project}");
        let all = on_with(with_command(), story(), IN_FORCE, "", (w, h)).screen(w, h);
        assert!(all.contains(" set"), "{all}");
    }
}
