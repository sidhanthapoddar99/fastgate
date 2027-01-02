//! The settings pages as a person meets them.

use crate::app::Msg;
use crate::catalogue::{Catalogue, From, Held};
use crate::testing::catalogue::story as settings_story;
use crate::testing::{Stage, blank, committed, fits_in, story};
use crate::theme::{Scheme, Theme};
use fastgate_status::{Capability, Part, Status, Switch};

mod advice;
mod here;
mod lists;
mod look;
mod scroll;
mod sections;
mod updates;

/// The pages' digits and moves: In force is `8`, Global `9`, and the menu goes on from Global.
const IN_FORCE: &str = "9";
const GLOBAL: &str = "@Global";
const PROJECT: &str = "@Global esc down enter";
const LOCAL: &str = "@Global esc down down enter";

/// Global in colour, after these keys.
fn stage(doc: Status, keys: &str, width: u16, height: u16) -> Stage {
    on(doc, GLOBAL, keys, (width, height))
}

/// In force in colour, after these keys.
fn settings(doc: Status, keys: &str, width: u16, height: u16) -> Stage {
    on(doc, IN_FORCE, keys, (width, height))
}

fn on(doc: Status, page: &str, keys: &str, size: (u16, u16)) -> Stage {
    on_with(settings_story(), doc, page, keys, size)
}

/// With these settings read, as the program would give them.
fn on_with(
    catalogue: Catalogue,
    doc: Status,
    page: &str,
    keys: &str,
    (width, height): (u16, u16),
) -> Stage {
    let mut stage = Stage::new(doc).theme(Theme::exact(Scheme::Violet));
    stage.settings = catalogue.clone();
    stage.send(Msg::Catalogue(Ok(catalogue)));
    stage.styled(width, height);
    stage.press(&format!("{page} {keys}"));
    stage
}

/// Wide enough for the list's full columns, and tall enough for Global's abilities.
fn full(doc: Status, keys: &str) -> String {
    stage(doc, keys, 200, 80).screen(200, 80)
}

/// The keys that move the selection from the first row to the first one whose key starts so.
fn to(stage: &mut Stage, starts: &str) -> String {
    let shown = stage.app().shown.as_ref().expect("a page is shown");
    let keys = shown.rows.iter().map(|at| &shown.fixed.items[*at].key.0);
    let at = keys.clone().position(|key| key.starts_with(starts));
    let at = at.unwrap_or_else(|| panic!("no row {starts:?} among {:?}", keys.collect::<Vec<_>>()));
    vec!["down"; at].join(" ")
}

/// Global at this size, on the first row whose key starts so, after these keys.
fn at_row(doc: Status, starts: &str, keys: &str, (width, height): (u16, u16)) -> Stage {
    let mut stage = stage(doc, "", width, height);
    let down = to(&mut stage, starts);
    stage.press(&format!("{down} {keys}"));
    stage
}

/// Where each text first stands, as a row of the screen.
fn rows_of(screen: &str, texts: &[&str]) -> Vec<usize> {
    let at = |text: &&str| {
        let found = screen.lines().position(|l| l.contains(text));
        found.unwrap_or_else(|| panic!("no {text:?} in\n{screen}"))
    };
    texts.iter().map(at).collect()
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
    let at = |name: &str, doc, page: &str, keys: &str, w, h| {
        let text = on(doc, page, keys, (w, h)).screen(w, h);
        (format!("{name}, {w} by {h}"), text)
    };
    committed(
        "setup",
        &[
            at("Global", story(), GLOBAL, "", 80, 24),
            (
                "Above the recommended RAM cache limit, 80 by 24".into(),
                at_row(
                    story(),
                    "choice:ram.budget",
                    "enter down down pgup right",
                    (80, 24),
                )
                .screen(80, 24),
            ),
            at("Global", story(), GLOBAL, "", 120, 40),
            at("Global", story(), GLOBAL, "", 160, 48),
            at("Global, at its end", story(), GLOBAL, "end", 120, 40),
            at("Nothing could be read", blank(), GLOBAL, "", 80, 24),
            at("In force", story(), IN_FORCE, "", 120, 40),
            at("In force", story(), IN_FORCE, "", 80, 24),
            at(
                "A setting is open",
                story(),
                IN_FORCE,
                "/ checks.limit enter enter",
                80,
                24,
            ),
            at(
                "The room for passes set by hand",
                story(),
                GLOBAL,
                "/ stored enter enter down down pgup",
                120,
                40,
            ),
            at(
                "Clean-up days on a large window",
                story(),
                GLOBAL,
                "/ many enter enter",
                160,
                60,
            ),
            at("The project's own", story(), PROJECT, "", 120, 40),
            at("Your own", story(), LOCAL, "", 120, 40),
        ],
    );
}

#[test]
fn long_values_and_problems_fit_at_every_size() {
    let mut catalogue = settings_story();
    catalogue.problems = vec!["a key is not known ".repeat(30); 2];
    for entry in &mut catalogue.entries {
        entry.key = format!("{}.{}", entry.key, "very-long-name".repeat(3));
        for held in &mut entry.set {
            held.value = format!("\"{}\"", "a long value ".repeat(40));
        }
    }
    for keys in ["9", "9 end", "@Global end", "@Global esc down enter end"] {
        for size in [(80, 24), (120, 40), (200, 60)] {
            let stage = on_with(catalogue.clone(), story(), keys, "", size);
            let shown = stage.screen(size.0, size.1);
            let wide = |l: &str| crate::fmt::cells(l) > usize::from(size.0);
            assert!(!shown.lines().any(wide), "{shown}");
        }
    }
    // The page names the theme, so its words change with it.
    for scheme in Scheme::ALL {
        for keys in ["@Global", "@Global down down down down down down"] {
            fits_in(Theme::exact(scheme), &story(), keys);
        }
    }
}

#[test]
fn what_is_off_comes_first_with_the_command_that_turns_it_on() {
    let mut stage = at_row(story(), "ability:", "", (120, 40));
    let screen = stage.screen(120, 40);
    // The first ability selected is the one that is off; the menu's own mark is left aside.
    assert!(screen.contains("│▌! off"), "{screen}");
    assert!(screen.contains("4 of 5 on") && screen.contains("! 1 can be turned on"));
    // Its own page says how to turn it on; 50 columns make the command wrap under its name.
    let page = at_row(story(), "ability:", "enter", (80, 40)).screen(80, 40);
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
    if let Part::Read(disks) = &mut doc.disks {
        for disk in &mut disks.disks {
            disk.wear = Part::Unknown {
                why: "the udisks service is not running".into(),
            };
            disk.wear_fix = Some("sudo systemctl enable --now udisks2".into());
        }
    }
    assert!(full(doc.clone(), "").contains("3 of 4 on"));
    let screen = at_row(doc.clone(), "ability:", "down enter", (200, 80)).screen(200, 80);
    assert!(screen.contains("How worn the disk is: unknown"), "{screen}");
    assert!(screen.contains("the udisks service is not running"));
    assert!(screen.contains("Turn it on    sudo systemctl enable --now udisks2"));
    // Beside a narrow list the words wrap, and none is lost.
    let narrow = at_row(doc, "ability:", "down enter", (80, 40)).screen(80, 40);
    for word in ["udisks", "service", "running", "systemctl", "udisks2"] {
        assert!(narrow.contains(word), "{word}:\n{narrow}");
    }
    // In the box no word is cut; the page dimmed behind it may cut its own.
    let said = ["Why ", "Turn it on "];
    let boxed = narrow
        .lines()
        .filter(|l| said.iter().any(|s| l.contains(s)));
    let inside = |l: &str| {
        l.split('│')
            .find(|p| said.iter().any(|s| p.contains(s)))
            .map(str::to_owned)
    };
    assert!(
        !boxed.filter_map(inside).any(|p| p.contains('…')),
        "{narrow}"
    );
}

#[test]
fn other_versions_are_compared_by_number() {
    let ran = |version: &str| {
        let mut doc = story();
        if let Part::Read(c) = &mut doc.commands {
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
    let help = at_row(story(), "ability:", "?", (120, 40)).screen(120, 40);
    assert!(
        help.contains("the user manager does not expose `io`"),
        "{help}"
    );
    let blank = at_row(blank(), "ability:", "?", (120, 40)).screen(120, 40);
    assert!(blank.contains("the store is locked"), "{blank}");
}

#[test]
fn the_settings_say_why_they_are_not_there() {
    let cases = [(
        crate::cx::Catalogued::Failed("fastgate.yaml:4: expected `:`".into()),
        IN_FORCE,
        "! fastgate.yaml:4: expected `:`",
    )];
    for (catalogued, page, said) in cases {
        let mut stage = Stage::new(story());
        stage.press(page);
        if let crate::cx::Catalogued::Failed(why) = catalogued {
            stage.send(Msg::Catalogue(Err(why)));
        }
        for (w, h) in [(80, 24), (120, 30)] {
            let screen = stage.screen(w, h);
            assert!(screen.contains(said), "{screen}");
        }
    }
    // Outside a project only the machine's settings are there.
    let mut outside = settings_story();
    outside.root = None;
    let project = on_with(outside.clone(), story(), PROJECT, "", (120, 30)).screen(120, 30);
    assert!(
        project.contains("Open fastgate tui inside a project"),
        "{project}"
    );
    let global = on_with(outside, story(), GLOBAL, "", (120, 30)).screen(120, 30);
    assert!(global.contains("Tips after a run"), "{global}");
}

#[test]
fn in_force_says_each_value_and_where_it_comes_from() {
    let screen = settings(story(), "", 200, 90).screen(200, 90);
    // Each group of settings is a box of its own.
    for title in ["General", "Boundary core", "Boundary web", "Checks"] {
        assert!(screen.contains(&format!("╭ {title} ")), "{title}\n{screen}");
    }
    // A variable wins over the project's file, and the mark says something else set it too.
    let case = line(&screen, "│ case-limit ");
    assert!(
        case.contains("2s") && case.contains("FASTGATE_CASE_LIMIT") && case.contains("+1"),
        "{case}"
    );
    let limit = line(&screen, "│ limit ");
    assert!(
        limit.contains("4m") && limit.contains("project local"),
        "{limit}"
    );
    // A list reads with commas, and nobody's value reads as the default.
    assert!(
        line(&screen, "paths ").contains("crates/**, Cargo.toml, Cargo.lock"),
        "{screen}"
    );
    assert!(
        line(&screen, "max-pass-bytes").contains("default"),
        "{screen}"
    );
}

#[test]
fn each_page_lists_what_its_file_may_hold_and_what_it_holds() {
    let page = |keys: &str| on(story(), keys, "", (200, 90)).screen(200, 90);
    let (global, project, local) = (page(GLOBAL), page(PROJECT), page(LOCAL));
    // A key only the machine may hold is on Global alone, as setup's choice.
    assert!(global.contains("Cores tests may use"), "{global}");
    assert!(!project.contains("reserve.cpu") && !local.contains("reserve.cpu"));
    assert!(
        !global.contains("╭ Boundary core"),
        "a boundary is the project's\n{global}"
    );
    // The file's own value, or `·` where it sets none.
    assert!(line(&project, "parallel ").contains(" no "), "{project}");
    assert!(line(&local, "parallel ").contains(" · "), "{local}");
    // The project's limit is in its file, but the person's own one wins.
    let limit = line(&project, "│ limit ");
    assert!(
        limit.contains("6m") && limit.contains("! 4m  project local"),
        "{limit}"
    );
    // What the view does not edit says where to.
    assert!(
        line(&project, "vulnerabilities.accept").contains("edit in .fastgate/fastgate.yaml"),
        "{project}"
    );
    // Each page says the file it writes.
    assert!(project.contains("Writes to") && project.contains("everyone, through git"));
    assert!(local.contains("local/fastgate.yaml"), "{local}");
}

#[test]
fn a_problem_with_a_file_stands_above_the_settings() {
    let mut catalogue = settings_story();
    catalogue.problems = vec!["fastgate.yaml:3: `checks.limitt` is not known".into()];
    let screen = on_with(catalogue, story(), IN_FORCE, "", (120, 40)).screen(120, 40);
    let at = |text: &str| screen.lines().position(|l| l.contains(text));
    assert!(at("! fastgate.yaml:3") < at("│ limit"), "{screen}");
    assert!(screen.contains("! 1 problem"), "{screen}");
}

#[test]
fn a_setting_opens_in_a_pop_up_with_every_place_that_sets_it() {
    let mut stage = settings(story(), "/ checks.limit enter", 120, 40);
    let list = stage.screen(120, 40);
    stage.press("enter");
    let page = stage.screen(120, 40);
    // The pop-up names the key, says what it does and every place that sets it, the one in
    // force first, and that this page changes nothing.
    assert!(line(&page, "checks · limit").contains('╭'), "{page}");
    assert!(page.contains("How long one whole check may take"), "{page}");
    assert!(
        line(&page, "● 4m").contains("local/fastgate.yaml:2"),
        "{page}"
    );
    assert!(
        line(&page, "6m").contains(".fastgate/fastgate.yaml:5"),
        "{page}"
    );
    assert!(line(&page, "60m").contains("the default"), "{page}");
    assert!(page.contains("Change it on the Global, Project or Project local page."));
    stage.press("esc");
    assert_eq!(stage.screen(120, 40), list);
}

#[test]
fn a_value_from_another_file_of_the_project_is_named_by_it() {
    let mut catalogue = settings_story();
    let entry = catalogue
        .entries
        .iter_mut()
        .find(|e| e.key == "checks.parallel");
    entry.expect("the story has it").set = vec![Held {
        value: "false".into(),
        from: From::Other,
        file: format!(
            "{}/.fastgate/boundaries/web.yaml:2",
            catalogue.root.clone().unwrap_or_default()
        ),
    }];
    let screen = on_with(catalogue, story(), IN_FORCE, "", (200, 50)).screen(200, 50);
    assert!(
        line(&screen, "parallel ").contains(".fastgate/boundaries/web.ya"),
        "{screen}"
    );
}
