//! A list is one setting, and the tile that counts the settings.

use super::{line, settings as stage};
use crate::testing::story;
use fastgate_status::{Part, Status};

/// The settings of a project with a command of twelve words, as the document has them.
fn with_lists() -> Status {
    let mut doc = story();
    let Part::Read(config) = &mut doc.config else {
        panic!("the story has its settings");
    };
    let words = "cargo nextest run --profile ci -E not|slow --jobs 4 a b --no-fail-fast";
    let rows = words.split(' ').enumerate().map(|(at, word)| {
        let mut row = config.rows[0].clone();
        row.key = format!("target.api.command[{at}]");
        row.value = word.replace('|', " ");
        row.source = format!("{}/fastgate.toml:40:{}", config.root.display(), 12 + at);
        row
    });
    let rows: Vec<_> = rows.collect();
    config.rows.extend(rows);
    for (at, path) in ["src/**", "Cargo.lock"].iter().enumerate() {
        let mut row = config.rows[0].clone();
        row.key = format!("rule[0].paths[{at}]");
        (row.value, row.source) = ((*path).into(), "built-in default".into());
        config.rows.push(row);
    }
    config.rows.sort_by(|a, b| a.key.cmp(&b.key));
    doc
}

#[test]
fn a_list_is_one_setting() {
    let screen = |keys: &str| stage(with_lists(), keys, 200, 50).screen(200, 50);
    let all = screen("");
    assert!(all.contains("65  "), "63 and two lists, not 14 more\n{all}");
    assert_eq!(all.matches("target.api.command").count(), 1, "{all}");
    // 80 columns make the command wrap under its name on its own page.
    let row = stage(with_lists(), "/ target.api.command enter enter", 80, 50).screen(80, 50);
    // In the order of the list, where 10 comes after 9.
    let command = "cargo nextest run --profile ci -E 'not slow'";
    assert!(row.contains(command), "{row}");
    assert!(
        line(&row, "--no-fail-fast").contains("              --jobs 4 a b --no-fail-fast"),
        "{row}"
    );
    assert!(row.contains("fastgate.toml:40"), "{row}");
    assert!(
        row.contains("fastgate config explain target.api.command"),
        "{row}"
    );
    assert!(screen("/ rule enter enter").contains("src/**, Cargo.lock"));
}

#[test]
fn the_number_of_changed_settings_is_never_cut() {
    let mut doc = story();
    if let Part::Read(config) = &mut doc.config {
        for row in &mut config.rows {
            row.source = "/home/dev/.fastgate/fastgate.toml:4:1".into();
        }
        let more = config.rows[0].clone();
        config
            .rows
            .extend((0..1_200).map(|n| fastgate_status::ConfigRow {
                key: format!("target.t{n:04}.tier"),
                ..more.clone()
            }));
    }
    for (width, said) in [(80, "1,263 changed"), (160, "1,263 changed from default")] {
        let screen = stage(doc.clone(), "", width, 24).screen(width, 24);
        assert!(screen.contains(said), "{screen}");
    }
}
