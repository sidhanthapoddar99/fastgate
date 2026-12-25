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
    catalogue.entries.push(Entry {
        key: "target.api.command".into(),
        group: "target api".into(),
        about: "The command that runs this target's tests.".into(),
        kind: Kind::List,
        default: None,
        name: "command".into(),
        files: [Layer::Project, Layer::Local]
            .map(|layer| (layer, "fastgate.yaml".into()))
            .into(),
        set: vec![Held {
            value: format!("[{}]", items.join(", ")),
            from: From::Layer(Layer::Project),
            file: "/home/dev/projects/fastgate/.worktrees/slot-3/fastgate.toml:40".into(),
        }],
        note: None,
        setup: None,
    });
    catalogue
}

#[test]
fn a_list_is_one_setting_and_a_command_reads_as_typed() {
    let all = on_with(with_command(), story(), IN_FORCE, "", (200, 50)).screen(200, 50);
    assert_eq!(all.matches("command ").count(), 1, "{all}");
    let command = "cargo nextest run --profile ci -E 'not slow' --jobs 4";
    assert!(line(&all, "command ").contains(command), "{all}");
    let open = on_with(
        with_command(),
        story(),
        IN_FORCE,
        "/ command enter enter",
        (80, 50),
    );
    let open = open.screen(80, 50);
    assert!(open.contains("fastgate.toml"), "{open}");
    // The pop-up shows the command as typed, not as TOML writes it.
    assert!(
        line(&open, "● cargo nextest run").contains("fastgate.toml:40"),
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
