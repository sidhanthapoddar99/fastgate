//! What the page says of a number that nobody could read.

use super::{line, with};
use crate::testing::{Stage, blank, story};
use fastgate_status::{Part, Switch};
use ratatui::crossterm::event::MouseEventKind;

/// A window with room for the machine's bars in the menu, and fastgate's part under each.
const TALL: (u16, u16) = (120, 50);

#[test]
fn the_first_document_is_being_read_and_not_unknown() {
    let mut doc = blank();
    let coming = || fastgate_status::NOT_READ.to_owned();
    doc.machine = Part::Unknown { why: coming() };
    doc.queue = Part::Unknown { why: coming() };
    doc.share = Part::Unknown { why: coming() };
    doc.disks = Part::Unknown { why: coming() };
    doc.commands = story().commands;
    for width in [80, 120] {
        let mut stage = Stage::reading();
        stage.first(doc.clone());
        let screen = stage.screen(width, 40);
        assert!(screen.contains("Reading the queue…"), "{screen}");
        assert!(!screen.contains("unknown"), "{screen}");
        assert!(
            screen.contains("These finished last") && screen.contains("Run ID "),
            "the store is read\n{screen}"
        );
    }
}

#[test]
fn one_part_that_is_unknown_leaves_the_others() {
    let locked = || "the store is locked".to_owned();
    let mut doc = story();
    doc.share = Part::Unknown { why: locked() };
    doc.disks = Part::Unknown { why: locked() };
    let screen = Stage::new(doc).screen(TALL.0, TALL.1);
    // The machine's part of the menu: fastgate's share of the processor and of the memory.
    assert_eq!(menu(&screen).matches(" ?/").count(), 2, "{screen}");
    assert!(line(&screen, "Writes ").contains("unknown"), "{screen}");
    let mut doc = story();
    doc.queue = Part::Unknown { why: locked() };
    let screen = Stage::new(doc).screen(TALL.0, TALL.1);
    assert!(screen.contains("What runs now is unknown"), "{screen}");
    assert!(
        line(&screen, "▌?").contains("the store is locked"),
        "{screen}"
    );
    assert!(screen.contains("│ Ask it "), "{screen}");
    assert!(screen.contains("│ fastgate queue"), "{screen}");
    assert!(screen.contains("╭ Last finished "), "{screen}");
    assert!(screen.contains("18.8/23.1/32"), "{screen}");
}

#[test]
fn a_part_that_could_not_be_measured_is_a_floor() {
    let mut doc = story();
    if let Part::Read(share) = &mut doc.share {
        (share.cpu_threads, share.memory, share.unmeasured) = (None, None, 1);
    }
    let mut stage = Stage::new(doc);
    // The machine's part of the menu has room for the short form of a floor.
    let wide = stage.screen(TALL.0, TALL.1);
    assert!(wide.contains("18.8+/23.1/32"), "{wide}");
    assert!(wide.contains("18.6+/41.3/64.0"), "{wide}");
    // The small menu has no machine part, and nothing there may show the floor as a whole.
    let small = stage.screen(80, 24);
    assert!(
        !small.contains("18.8/") && !small.contains("18.6/"),
        "{small}"
    );
    stage.press("?");
    assert!(
        stage
            .screen(120, 40)
            .contains("at least: 1 run could not be measured.")
    );
}

#[test]
fn every_unknown_of_the_selected_row_has_its_reason() {
    let doc = with(|q| {
        let run = &mut q.running[0];
        (run.usual_ms, run.cpu_threads, run.memory_now) = (None, None, None);
        q.waiting[1].estimate_ms = None;
    });
    let read = |keys: &str| {
        let mut stage = Stage::new(doc.clone());
        stage.styled(120, 40);
        stage.press(keys);
        stage.screen(120, 40)
    };
    let running = read("up ?");
    for text in ["not finished often enough", "Cores  ", "Memory  "] {
        assert!(running.contains(text), "{text}\n{running}");
    }
    assert!(read("down ?").contains("nobody knows: a run that holds it"));
}

#[test]
fn the_disk_part_says_where_it_is_turned_on() {
    let said = |doc| hovered(&mut Stage::new(doc), "Writes");
    assert!(said(story()).contains("fastgate's part is off in Setup"));
    let mut doc = story();
    for ability in &mut doc.capabilities {
        ability.state = Switch::Unknown;
    }
    assert!(said(doc.clone()).contains("fastgate's part is unknown"));
    for ability in &mut doc.capabilities {
        ability.state = Switch::On;
    }
    assert!(said(doc).ends_with("all programs together."));
}

#[test]
fn the_machine_says_its_numbers_in_words_where_the_mouse_rests() {
    let mut s = Stage::new(story());
    let processor = hovered(&mut s, "Processor");
    assert_eq!(
        processor,
        "Processor: fastgate uses 18.8 threads, 23.1 of 32 threads are busy."
    );
    assert_eq!(
        hovered(&mut s, "Memory"),
        "Memory: fastgate uses 18.6 GiB, 41.3 of 64.0 GiB are in use."
    );
    // Off the machine, the words go.
    s.mouse(MouseEventKind::Moved, (60, 10));
    assert!(s.app().notice.is_none());
}

/// What the notice says with the mouse on the menu's line that starts with `name`.
fn hovered(s: &mut Stage, name: &str) -> String {
    let screen = s.screen(120, 40);
    let y = screen
        .lines()
        .position(|l| {
            l.split('│')
                .nth(1)
                .is_some_and(|m| m.trim().starts_with(name))
        })
        .expect("the line is drawn");
    s.mouse(
        MouseEventKind::Moved,
        (4, u16::try_from(y).expect("on screen")),
    );
    match &s.app().notice {
        Some(crate::app::Notice::Hover(says)) => says.clone(),
        other => panic!("no hover: {other:?}"),
    }
}

/// The words of the side menu, where a narrow line wraps onto the next one, joined by spaces.
fn menu(screen: &str) -> String {
    let side = screen.lines().filter_map(|l| l.split('│').nth(1));
    let words: Vec<&str> = side.map(str::trim).filter(|l| !l.is_empty()).collect();
    words.join(" ")
}

#[test]
fn a_run_of_several_targets_is_not_said_to_need_more_runs() {
    let help = |target: &str| {
        let mut stage = Stage::new(with(|q| {
            q.running.truncate(1);
            (q.running[0].target, q.running[0].usual_ms) = (target.into(), None);
        }));
        stage.styled(120, 40);
        stage.press("up up ?");
        stage.screen(120, 40)
    };
    let several = help("several targets");
    let why = "It has several targets, so no usual time is kept for it.";
    assert!(several.contains(why), "{several}");
    assert!(!several.contains("not finished often enough"), "{several}");
    assert!(help("long").contains("not finished often enough"));
}
