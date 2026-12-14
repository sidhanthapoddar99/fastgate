//! What the page says of a number that nobody could read.

use super::{line, with};
use crate::testing::{Stage, blank, story};
use fastgate_status::{Part, Switch};

#[test]
fn the_first_document_is_being_read_and_not_unknown() {
    let mut doc = blank();
    let coming = || fastgate_status::NOT_READ.to_owned();
    doc.machine = Part::Unknown { why: coming() };
    doc.queue = Part::Unknown { why: coming() };
    doc.share = Part::Unknown { why: coming() };
    doc.disks = Some(Part::Unknown { why: coming() });
    doc.commands = story().commands;
    for width in [80, 120] {
        let mut stage = Stage::reading();
        stage.first(doc.clone());
        let screen = stage.screen(width, 40);
        assert!(screen.contains("Reading the queue…"), "{screen}");
        assert!(!screen.contains("unknown"), "{screen}");
        assert!(
            screen.contains("These finished last") && screen.contains("It took"),
            "the store is read\n{screen}"
        );
    }
}

#[test]
fn one_part_that_is_unknown_leaves_the_others() {
    let locked = || "the store is locked".to_owned();
    let mut doc = story();
    doc.share = Part::Unknown { why: locked() };
    doc.disks = None;
    let screen = Stage::new(doc).screen(120, 40);
    // The machine's part of the menu: fastgate's share of the processor and of the memory.
    assert_eq!(screen.matches("fastgate unknown").count(), 2, "{screen}");
    assert!(line(&screen, "Writes ").contains("unknown"), "{screen}");
    let mut doc = story();
    doc.queue = Part::Unknown { why: locked() };
    let screen = Stage::new(doc).screen(120, 40);
    assert!(screen.contains("What runs now is unknown"), "{screen}");
    assert!(
        line(&screen, "▌?").contains("the store is locked"),
        "{screen}"
    );
    assert!(screen.contains("Ask it       fastgate queue"), "{screen}");
    assert!(screen.contains("╭ Last finished "), "{screen}");
    assert!(screen.contains("23.1 of 32 threads"), "{screen}");
}

#[test]
fn a_part_that_could_not_be_measured_is_a_floor() {
    let mut doc = story();
    if let Part::Read(share) = &mut doc.share {
        (share.cpu_threads, share.memory, share.unmeasured) = (None, None, 1);
    }
    let mut stage = Stage::new(doc);
    // The machine's part of the menu has room for the short form of a floor.
    let wide = stage.screen(120, 40);
    assert!(wide.contains("fastgate 18.8+"), "{wide}");
    assert!(wide.contains("fastgate 18.6+ GiB"), "{wide}");
    // The small menu has no machine part, and nothing there may show the floor as a whole.
    let small = stage.screen(80, 24);
    assert!(
        !small.contains("fastgate 18.8 ") && !small.contains("fastgate 18.6 GiB"),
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
    for text in ["not finished often enough", "Threads  ", "Memory  "] {
        assert!(running.contains(text), "{text}\n{running}");
    }
    assert!(read("down ?").contains("nobody knows: a run that holds it"));
}

#[test]
fn the_disk_part_says_where_it_is_turned_on() {
    let screen = menu(&Stage::new(story()).screen(120, 40));
    assert!(screen.contains("fastgate's part: off in Setup"), "{screen}");
    let mut doc = story();
    for ability in &mut doc.capabilities {
        ability.state = Switch::Unknown;
    }
    let screen = menu(&Stage::new(doc.clone()).screen(120, 40));
    assert!(screen.contains("fastgate's part unknown"), "{screen}");
    for ability in &mut doc.capabilities {
        ability.state = Switch::On;
    }
    let screen = menu(&Stage::new(doc).screen(120, 40));
    assert!(screen.contains("all programs together"), "{screen}");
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
