//! The page as a person meets it.

use crate::testing::{Stage, blank, committed, fits, story};
use crate::theme::{Scheme, Theme};
use fastgate_status::{Capability, NOT_READ, Part, Status, Switch};

mod lists;
mod look;

/// The machine's page in colour, after these keys.
fn stage(doc: Status, keys: &str, width: u16, height: u16) -> Stage {
    on(doc, "8", keys, (width, height))
}

/// Current settings in colour, after these keys: the menu goes on from Setup project.
fn settings(doc: Status, keys: &str, width: u16, height: u16) -> Stage {
    on(doc, "9 esc down down enter", keys, (width, height))
}

fn on(doc: Status, page: &str, keys: &str, (width, height): (u16, u16)) -> Stage {
    let mut stage = Stage::new(doc).theme(Theme::exact(Scheme::Violet));
    stage.styled(width, height);
    stage.press(&format!("{page} {keys}"));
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
    let at_settings = |name: &str, doc, keys: &str, w, h| {
        let text = settings(doc, keys, w, h).screen(w, h);
        (format!("{name}, {w} by {h}"), text)
    };
    committed(
        "setup",
        &[
            at("One ability is off", story(), "", 80, 24),
            at("One ability is off", story(), "", 120, 40),
            at("One ability is off", story(), "", 160, 48),
            at("The theme is selected", story(), "down down", 80, 24),
            at("Nothing could be read", blank(), "", 80, 24),
            at_settings("Every setting", story(), "", 120, 40),
            at_settings("A setting is selected", story(), "/ budget enter", 80, 24),
            at_settings("The project's own", story(), "esc up up enter", 120, 40),
            at_settings("Your own, none here", story(), "esc up enter", 120, 40),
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
    assert!(screen.contains("4 of 5 on") && screen.contains("! 1 can be turned on"));
    // Its own page says how to turn it on; 50 columns make the command wrap under its name.
    let page = self::stage(story(), "enter", 80, 40).screen(80, 40);
    assert!(
        line(&page, "Turn it on    ").contains("fastgate doctor --fix"),
        "{page}"
    );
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
    assert!(full(doc.clone(), "").contains("3 of 4 on"));
    let screen = full(doc.clone(), "down enter");
    assert!(screen.contains("How worn the disk is: unknown"), "{screen}");
    assert!(screen.contains("the udisks service is not running"));
    assert!(screen.contains("Turn it on    sudo systemctl enable --now udisks2"));
    // Beside a narrow list the words wrap, and none is lost.
    let narrow = stage(doc, "down enter", 80, 40).screen(80, 40);
    for word in ["udisks", "service", "running", "systemctl", "udisks2"] {
        assert!(narrow.contains(word), "{word}:\n{narrow}");
    }
    // Under the title, whose question gives way at this width, no word is cut.
    let body: Vec<&str> = narrow.lines().skip(3).collect();
    assert!(!body.iter().any(|l| l.contains('…')), "{narrow}");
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
            // The machine's page keeps its abilities and says nothing of the project's settings.
            let machine = stage(doc.clone(), "end", width, height).screen(width, height);
            assert!(!machine.contains(said), "{machine}");
            assert!(
                machine.contains("Bytes a run is writing right now"),
                "{machine}"
            );
            assert!(machine.contains("4 of 5 on"), "{machine}");
            let mut stage = settings(doc, "", width, height);
            let screen = stage.screen(width, height);
            assert!(screen.contains(said), "{screen}");
            stage.press("c");
            assert!(format!("{:?}", stage.did).contains("fastgate config show"));
        }
    }
}

#[test]
fn what_someone_set_stands_before_the_defaults_without_the_column() {
    let screen = settings(story(), "", 200, 60).screen(200, 60);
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
        let mut stage = settings(story(), "/ api_token enter", width, height);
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
        let screen = settings(doc.clone(), "", width, 40).screen(width, 40);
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
    let screen = settings(story(), "/ test.budget enter enter", 80, 40).screen(80, 40);
    assert!(screen.contains("test.budget: 1s"), "{screen}");
    assert!(screen.contains("set in fastgate.toml:6"), "{screen}");
    assert!(screen.contains("What test.budget does."), "{screen}");
    let wins = line(&screen, "Wins over");
    assert!(
        wins.contains("the same setting in 1 other place"),
        "{screen}"
    );
    assert!(line(&screen, "Read more").contains("fastgate config explain test.budget"));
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

#[test]
fn each_settings_page_lists_its_own_layer_and_current_settings_lists_all() {
    let mut doc = story();
    if let Part::Read(config) = &mut doc.config {
        let mine = config.rows.iter_mut().find(|r| r.key == "test.budget");
        mine.expect("the story sets it").source = "fastgate.local.toml:2:1".into();
    }
    let page = |keys: &str| settings(doc.clone(), keys, 200, 60).screen(200, 60);
    let (project, local, all) = (page("esc up up enter"), page("esc up enter"), page(""));
    let machine = stage(doc.clone(), "", 200, 60).screen(200, 60);
    // Set in the home, for every project on the machine: setup's choice, not a second row.
    assert!(machine.contains("Cores tests may use"), "{machine}");
    assert!(!machine.contains("reserve.cpu"), "{machine}");
    assert!(!project.contains("reserve.cpu") && !local.contains("reserve.cpu"));
    // Set in the project's shared file.
    assert!(project.contains("target.fastgate.runner"), "{project}");
    assert!(!local.contains("target.fastgate.runner") && !machine.contains("target.fastgate"));
    // Set in the person's own file.
    assert!(local.contains("test.budget"), "{local}");
    assert!(!project.contains("test.budget"), "{project}");
    for key in [
        "reserve.cpu",
        "target.fastgate.runner",
        "test.budget",
        "beta.intelligence",
    ] {
        assert!(all.contains(key), "{key}\n{all}");
    }
}

#[test]
fn a_setting_opens_in_a_pop_up_over_its_list_and_esc_closes_it() {
    let mut stage = settings(story(), "/ test.budget enter", 120, 40);
    let list = stage.screen(120, 40);
    // The list has no detail beside it.
    assert!(!list.contains("What test.budget does."), "{list}");
    stage.press("enter");
    let page = stage.screen(120, 40);
    assert!(line(&page, "test.budget: 1s").contains('╭'), "{page}");
    assert!(page.contains("What test.budget does."), "{page}");
    assert!(page.contains("set in fastgate.toml:6"), "{page}");
    assert!(page.contains("Esc close"), "{page}");
    stage.press("esc");
    assert_eq!(stage.screen(120, 40), list);
    stage.press("enter left");
    assert_eq!(stage.screen(120, 40), list, "← closes too");
}
