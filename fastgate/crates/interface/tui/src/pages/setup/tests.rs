//! The page as a person meets it.

use crate::testing::{Stage, blank, committed, fits, story};
use crate::theme::{Scheme, Theme};
use fastgate_status::{Capability, NOT_READ, Part, Status, Switch};

mod lists;
mod look;

/// The page in colour, after these keys.
fn stage(doc: Status, keys: &str, width: u16, height: u16) -> Stage {
    let mut stage = Stage::new(doc).theme(Theme::exact(Scheme::Violet));
    stage.styled(width, height);
    stage.press(&format!("8 {keys}"));
    stage
}

/// Beside the detail at 120 columns the list leaves how an ability works and where a setting is
/// set to the detail.
fn screen(doc: Status, keys: &str) -> String {
    stage(doc, keys, 120, 40).screen(120, 40)
}

/// Wide enough for the list's full columns beside the detail.
fn full(doc: Status, keys: &str) -> String {
    stage(doc, keys, 200, 50).screen(200, 50)
}

/// The first line of the screen that holds the text.
fn line<'a>(screen: &'a str, text: &str) -> &'a str {
    let found = screen.lines().find(|l| l.contains(text));
    found.unwrap_or_else(|| panic!("no {text:?} in\n{screen}"))
}

fn with_ability(name: &str, change: impl Fn(&mut Capability)) -> Status {
    let mut doc = story();
    let found = doc.capabilities.iter_mut().find(|c| c.name == name);
    change(found.expect("the story has it"));
    doc
}

#[test]
fn every_screen_is_as_committed() {
    let at = |name: &str, doc, keys: &str, w, h| {
        let text = stage(doc, keys, w, h).screen(w, h);
        (format!("{name}, {w} by {h}"), text)
    };
    committed(
        "setup",
        &[
            at("One ability is off", story(), "", 80, 24),
            at("One ability is off", story(), "", 120, 40),
            at("One ability is off", story(), "", 160, 48),
            at("A setting is selected", story(), "/ budget enter", 80, 24),
            at("The theme is selected", story(), "down down", 80, 24),
            at("Nothing could be read", blank(), "", 80, 24),
        ],
    );
}

#[test]
fn long_values_and_warnings_fit_at_every_size() {
    let mut doc = story();
    if let Part::Read(config) = &mut doc.config {
        config.warnings = vec!["a key is not known ".repeat(30); 4];
        for row in &mut config.rows {
            (row.value, row.overrides) = ("a long value ".repeat(40), 12);
        }
    }
    fits(&doc, "8 down down down down down down");
    fits(&doc, "8 end");
}

#[test]
fn what_is_off_comes_first_with_the_command_that_turns_it_on() {
    let mut stage = stage(story(), "", 120, 40);
    let screen = stage.screen(120, 40);
    assert!(line(&screen, "▌").contains("! off"), "{screen}");
    // The command wraps under its name, where one line would cut it.
    assert!(line(&screen, "Turn it on    ").contains("fastgate doctor --fix"));
    assert!(line(&screen, "io-accounting").contains("              io-accounting"));
    assert!(screen.contains("4 of 5 on") && screen.contains("! 1 can be turned on"));
    stage.press("c");
    let sent = format!("{:?}", stage.did);
    assert!(
        sent.contains("fastgate doctor --fix io-accounting"),
        "{sent}"
    );
    stage.press("down c");
    assert!(stage.screen(120, 40).contains("It is on already."));
}

#[test]
fn an_ability_that_could_not_be_checked_is_in_neither_count() {
    let doc = with_ability("pressure", |c| {
        c.state = Switch::Unknown;
        c.detail = "the pressure file could not be read".into();
    });
    let screen = full(doc, "");
    assert!(screen.contains("3 of 4 on"), "{screen}");
    let row = line(&screen, "Hold new runs when memory is short");
    assert!(
        row.contains("? unknown") && row.contains("could not be read"),
        "{row}"
    );
}

#[test]
fn an_ability_that_the_view_does_not_know_shows_its_own_words() {
    let doc = with_ability("pressure", |c| {
        c.name = "brand-new".into();
        c.title = "A new thing".into();
        c.detail = "it says what it does".into();
    });
    let screen = full(doc, "");
    assert!(line(&screen, "A new thing").contains("it says what it does"));
}

#[test]
fn a_disk_that_cannot_be_asked_says_why_and_what_helps() {
    let mut doc = story();
    if let Some(Part::Read(disks)) = &mut doc.disks {
        for disk in &mut disks.disks {
            disk.wear = Part::Unknown {
                why: "the udisks service is not running".into(),
            };
            disk.wear_fix = Some("sudo systemctl enable --now udisks2".into());
        }
    }
    let screen = full(doc.clone(), "down");
    assert!(screen.contains("How worn the disk is: unknown"), "{screen}");
    assert!(screen.contains("the udisks service is not running"));
    assert!(screen.contains("Turn it on    sudo systemctl enable --now udisks2"));
    assert!(screen.contains("3 of 4 on"));
    // Beside a narrow list the words wrap, and none is lost.
    let narrow = self::screen(doc, "down");
    for word in ["udisks", "service", "running", "systemctl", "udisks2"] {
        assert!(narrow.contains(word), "{word}:\n{narrow}");
    }
    assert!(!narrow.contains('…'), "{narrow}");
}

#[test]
fn a_config_that_does_not_load_leaves_the_abilities() {
    let why = "fastgate.toml:4:1: expected `=`";
    for (part, said) in [
        (
            Part::Unknown { why: why.into() },
            "The settings could not be read",
        ),
        (
            Part::None {
                why: "no fastgate.toml here".into(),
            },
            "no settings of its own",
        ),
        (
            Part::None {
                why: NOT_READ.into(),
            },
            "The settings are being read",
        ),
    ] {
        for (width, height) in [(80, 24), (120, 30)] {
            let mut doc = story();
            doc.config = part.clone();
            let mut stage = stage(doc, "end", width, height);
            let screen = stage.screen(width, height);
            assert!(screen.contains(said), "{screen}");
            assert!(
                screen.contains("Bytes a run is writing right now"),
                "{screen}"
            );
            assert!(screen.contains("4 of 5 on"), "{screen}");
            stage.press("c");
            assert!(format!("{:?}", stage.did).contains("fastgate config show"));
        }
    }
}

#[test]
fn what_someone_set_stands_before_the_defaults_without_the_column() {
    let screen = stage(story(), "", 200, 60).screen(200, 60);
    let at = |text: &str| {
        let found = screen.lines().position(|l| l.contains(text));
        found.unwrap_or_else(|| panic!("no {text:?} in\n{screen}"))
    };
    assert!(at("target.fastgate.runner ") < at("beta.intelligence.enabled"));
    // The row in the list's box, without the detail on the same line.
    let row = |text: &str| {
        let boxes = line(&screen, text).split('│');
        boxes
            .into_iter()
            .find(|b| b.contains(text))
            .unwrap_or_default()
            .trim_end()
    };
    let cpu = row("reserve.cpu");
    assert!(
        cpu.contains("8 threads") && cpu.ends_with("/fastgate.toml:3"),
        "{cpu}"
    );
    assert!(row("test.budget").ends_with("  fastgate.toml:6"));
    assert!(line(&screen, "cache.git-ignore").contains(" yes "));
}

#[test]
fn a_secret_never_shows() {
    for (width, height) in [(80, 24), (120, 40), (200, 60)] {
        let mut stage = stage(story(), "/ api_token enter", width, height);
        let screen = stage.screen(width, height);
        assert!(screen.contains("hidden"), "{screen}");
        assert!(!screen.contains("[redacted]"), "{screen}");
        stage.press("?");
        assert!(!stage.screen(width, height).contains("[redacted]"));
    }
}

#[test]
fn a_warning_about_the_settings_stands_above_them() {
    let mut doc = story();
    if let Part::Read(config) = &mut doc.config {
        config.warnings = vec!["`cache.size` is not known, and it is ignored".into()];
    }
    for width in [80, 120] {
        let screen = stage(doc.clone(), "", width, 40).screen(width, 40);
        let at = |text: &str| screen.lines().position(|l| l.contains(text));
        assert!(
            at("! `cache.size` is not known") < at("reserve.cpu"),
            "{screen}"
        );
        assert!(line(&screen, "0.1.230").contains("66") || screen.contains("! 1 warning"));
    }
}

#[test]
fn the_selected_setting_says_what_it_does_and_what_it_wins_over() {
    let screen = screen(story(), "/ test.budget enter");
    // The value has its own line where the title and the place do not both fit.
    assert!(line(&screen, "Value         ").contains("1s"), "{screen}");
    assert!(screen.contains("set in fastgate.toml:6"), "{screen}");
    assert!(screen.contains("What test.budget does."), "{screen}");
    // Beside a narrow list the sentences wrap, and every word stays.
    let wins = line(&screen, "Wins over");
    assert!(wins.contains("the same setting in 1"), "{screen}");
    assert!(line(&screen, "other place").contains("              other place"));
    assert!(line(&screen, "Read more").contains("fastgate config explain"));
    assert!(
        line(&screen, "              test.budget").contains("│"),
        "{screen}"
    );
}

#[test]
fn other_versions_are_compared_by_number() {
    let ran = |version: &str| {
        let mut doc = story();
        if let Some(Part::Read(c)) = &mut doc.commands {
            c.runs.iter_mut().for_each(|r| r.fastgate = version.into());
        }
        full(doc, "")
    };
    assert!(ran("0.1.9").contains("1 older one ran this week"));
    assert!(ran("0.1.1000").contains("! 1 newer one ran this week"));
    let odd = ran("a build of mine");
    assert!(!odd.contains("ran this week"), "{odd}");
}

#[test]
fn help_keeps_the_exact_words() {
    let help = screen(story(), "?");
    assert!(
        help.contains("the user manager does not expose `io`"),
        "{help}"
    );
    let blank = screen(blank(), "?");
    assert!(blank.contains("the store is locked"), "{blank}");
}
