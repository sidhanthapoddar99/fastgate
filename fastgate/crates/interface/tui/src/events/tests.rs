//! The loop itself, with a source, a screen and a clock of the test's own.

mod analyses;
mod world;

use super::*;
use crate::testing::listed_of;
use crate::testing::{placed, story};
use fastgate_status::Part;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::sync::atomic::{AtomicU64, Ordering};
use world::{Does, Frames, Hands, Stories, app, key, play, pressed, real};

const NEVER: u32 = u32::MAX;

#[test]
fn the_first_document_is_drawn_when_it_comes_not_at_the_next_tick() {
    let begin = Instant::now();
    let quits = |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |frame| {
            if frame.contains("dev-desktop") {
                hands.press('q');
            }
        })
    };
    let played = play(NEVER, quits, real);
    assert!(played.ended.is_ok());
    assert!(
        played.frames[0].contains("Reading…"),
        "the empty frame stands at once"
    );
    assert!(
        begin.elapsed() < Duration::from_millis(900),
        "{:?}",
        begin.elapsed()
    );
}

#[test]
fn a_document_costs_one_frame_however_many_came_while_the_screen_was_stuck() {
    let (slot, (mail, inbox)) = (Slot::default(), channel());
    let out = Outbox {
        slot: Arc::clone(&slot),
        mail,
    };
    for _ in 0..1_000 {
        assert!(out.put(story(), false));
    }
    assert_eq!(
        inbox.try_iter().count(),
        1,
        "one message for the newest document"
    );
    assert!(slot.lock().expect("nobody panicked").is_some());
}

#[test]
fn a_reader_that_panics_ends_the_view() {
    for after in [0, 1] {
        let played = play(after, |_| Box::new(|_| {}), real);
        let why = played
            .ended
            .expect_err("old numbers must not stay")
            .to_string();
        assert!(why.contains("stopped reading"), "{why}");
    }
}

#[test]
fn a_stop_signal_ends_it_within_a_second() {
    let stops = |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |_| hands.does.stop.store(true, Ordering::Relaxed))
    };
    let begin = Instant::now();
    assert!(play(NEVER, stops, real).ended.is_ok());
    assert!(begin.elapsed() < Duration::from_millis(1_500));
}

#[test]
fn a_theme_chosen_just_before_the_end_is_saved() {
    let mut done = false;
    let picks = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |frame| {
            if frame.contains("Disk") && !frame.contains("Reading") && !done {
                done = true;
                let enter = || pressed(KeyCode::Enter);
                // Into Global from the menu, then find the theme and pick it.
                let into = [key('9'), pressed(KeyCode::Down), enter()];
                let to_theme = "/theme".chars().map(key);
                let presses = into.into_iter().chain(to_theme);
                for press in presses.chain([enter(), enter(), key('q')]) {
                    hands.mail.send(press).expect("the loop listens");
                }
            }
        })
    };
    let played = play(NEVER, picks, real);
    assert!(played.ended.is_ok());
    assert_eq!(played.actions.saved.load(Ordering::Relaxed), 1);
}

#[test]
fn a_page_chosen_just_before_the_end_is_kept_and_a_slow_disk_gets_only_the_newest() {
    let mut done = false;
    let turns = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |frame| {
            if frame.contains("dev-desktop") && !done {
                done = true;
                "3456".chars().chain(['q']).for_each(|c| hands.press(c));
            }
        })
    };
    let played = play(NEVER, turns, real);
    assert!(played.ended.is_ok());
    let kept = lock(&played.actions.kept).clone();
    assert!(
        kept.len() <= 2,
        "one that was under way and the last: {kept:?}"
    );
    let last = kept.last().expect("a place was kept");
    assert!(last.contains("page=Disk\n"), "{last}");
}

#[test]
fn an_install_under_way_ends_before_the_view_closes() {
    let mut done = false;
    let installs = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |frame| {
            if frame.contains("0.1.231 is out") && !done {
                done = true;
                let enter = || pressed(KeyCode::Enter);
                let into = [key('9'), pressed(KeyCode::Down), enter()];
                let to_install = "/install update".chars().map(key);
                let presses = into.into_iter().chain(to_install);
                for press in presses.chain([enter(), enter(), key('q')]) {
                    hands.mail.send(press).expect("the loop listens");
                }
            }
        })
    };
    let played = play(NEVER, installs, real);
    assert!(played.ended.is_ok());
    assert_eq!(played.actions.installed.load(Ordering::Relaxed), 1);
    let last = played.frames.last().expect("it drew");
    assert!(last.contains("The view closes when it is done"), "{last}");
}

#[test]
fn at_rest_it_reads_and_draws_about_once_a_second() {
    let begin = Instant::now();
    let quits = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |_| {
            if begin.elapsed() > Duration::from_millis(3_500) {
                hands.press('q');
            }
        })
    };
    let wall = |_| Clock {
        wall_ms: fastgate_base::time::now_ms(),
        steady_ms: fastgate_base::time::now_ms(),
    };
    let played = play(NEVER, quits, wall);
    let seconds = begin.elapsed().as_secs() as usize + 1;
    // The empty frame, the first document and the full one come on top, and a busy machine can
    // make a document later than the tick once in a while.
    let most = 3 + seconds + 2;
    assert!(
        played.frames.len() <= most,
        "{} frames in {seconds}s",
        played.frames.len()
    );
    assert!((4..=7).contains(&played.read), "{} reads", played.read);
}

#[test]
fn a_command_gets_the_terminal_once_and_the_view_goes_on_after_it() {
    let mut done = false;
    let turns_on = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |frame| {
            if frame.contains("dev-desktop") && !done {
                done = true;
                // Global has no digit: it stands under In force in the menu.
                hands.press('9');
                let presses = [pressed(KeyCode::Down), pressed(KeyCode::Enter)];
                let find = "/bytes a run".chars().map(key);
                let presses = presses.into_iter().chain(find);
                for press in presses.chain([pressed(KeyCode::Enter), key('f')]) {
                    hands.mail.send(press).expect("the loop listens");
                }
            }
            if frame.contains("ended. Reading") {
                hands.press('q');
            }
        })
    };
    let played = play(NEVER, turns_on, real);
    assert!(played.ended.is_ok());
    assert_eq!(played.handed, 1);
    let ran = lock(&played.actions.ran).clone();
    assert_eq!(ran, ["fastgate doctor --fix io-accounting"]);
}

/// A person pressed the key while the old rows were on the screen.
#[test]
fn a_key_acts_on_the_row_that_was_drawn_not_on_one_that_came_with_it() {
    let copies = |hands: Hands| -> Box<dyn FnMut(&str)> {
        let mut step = 0;
        Box::new(move |frame| match step {
            0 if frame.contains("dev-desktop") => {
                step = 1;
                hands.press('3');
                // Into the page, and into the project of the folder in view.
                for enter in [pressed(KeyCode::Enter), pressed(KeyCode::Enter)] {
                    hands.mail.send(enter).expect("the loop listens");
                }
            }
            1 if frame.contains("Runs › fastgate") && frame.contains("14:19") => {
                step = 2;
                let mut doc = story();
                let own = |r: &fastgate_status::CommandRun| r.project.starts_with("fastgate-");
                let mut project = None;
                if let Part::Read(c) = &mut doc.commands {
                    let newest = c.runs.iter().position(own).expect("a run of it");
                    project = Some(c.runs.remove(newest).project);
                }
                let wanted = fastgate_status::RunsWanted {
                    project,
                    ..Default::default()
                };
                let doc = listed_of(doc, &wanted);
                // The document stands before the key in the queue.
                *hands.slot.lock().expect("nobody panicked") = Some((Box::new(doc), false));
                hands.mail.send(Mail::Document).expect("the loop listens");
                hands.press('c');
                hands.press('q');
            }
            _ => {}
        })
    };
    let played = play(NEVER, copies, real);
    let drawn = "cd /home/dev/projects/fastgate/.worktrees/slot-4 && fastgate gate";
    assert_eq!(played.sent, [osc52(drawn)]);
}

#[test]
fn of_mouse_moves_in_a_row_only_the_last_is_answered() {
    let at = |kind, column| {
        Mail::Said(Msg::Mouse(MouseEvent {
            kind,
            column,
            row: 1,
            modifiers: KeyModifiers::NONE,
        }))
    };
    let (moved, down) = (
        MouseEventKind::Moved,
        MouseEventKind::Down(MouseButton::Left),
    );
    let mails = vec![
        at(moved, 1),
        at(moved, 2),
        at(down, 2),
        at(moved, 3),
        at(moved, 4),
    ];
    let kept = last_moves(mails).into_iter().map(|mail| match mail {
        Mail::Said(Msg::Mouse(event)) => event.column,
        _ => panic!("only the mouse was sent"),
    });
    assert_eq!(kept.collect::<Vec<_>>(), [2, 2, 4]);
}

#[test]
fn another_program_in_place_is_offered_and_r_hands_the_terminal_over_and_back_with_why() {
    let mut step = 0;
    let restarts = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |frame| match step {
            0 if frame.contains("dev-desktop") => {
                *lock(&hands.does.in_place) = Some(placed(1));
                step = 1;
            }
            1 if frame
                .contains("fastgate 0.1.231 is installed, the view restarts when you pause") =>
            {
                hands.press('R');
                step = 2;
            }
            2 if frame.contains("fastgate did not restart: the new program could not start") => {
                hands.press('q');
                step = 3;
            }
            _ => {}
        })
    };
    let played = play(NEVER, restarts, real);
    assert!(played.ended.is_ok());
    assert_eq!(
        played.handed, 1,
        "the terminal went to the new program once"
    );
    assert_eq!(played.actions.restarts.load(Ordering::Relaxed), 1);
    let last = played.frames.last().expect("frames");
    assert!(
        last.contains("R restarts it"),
        "it is still offered:\n{last}"
    );
}

/// The clock goes ten times as fast, so a person's pause is over in a second.
#[test]
fn in_a_pause_the_view_restarts_by_itself_and_tries_a_file_that_does_not_start_only_once() {
    let mut frames_after = 0;
    let waits = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        *lock(&hands.does.in_place) = Some(placed(1));
        Box::new(move |frame| {
            if frame.contains("fastgate did not restart: the new program could not start") {
                frames_after += 1;
                if frames_after == 3 {
                    hands.press('q');
                }
            }
        })
    };
    let fast = |since: Duration| Clock {
        wall_ms: crate::testing::NOW as u64 + since.as_millis() as u64,
        steady_ms: since.as_millis() as u64 * 10,
    };
    let played = play(NEVER, waits, fast);
    assert!(played.ended.is_ok());
    assert_eq!(played.actions.restarts.load(Ordering::Relaxed), 1);
    assert_eq!(played.handed, 1);
    let back = lock(&played.actions.back).clone();
    assert!(back.contains("page=Now\n"), "{back}");
    assert!(back.contains("before=0.1.230\n"), "{back}");
}

/// The pause ends while a key waits to be read: the key came with the end, or while the frame
/// after it was drawn.
#[test]
fn a_key_that_waits_when_the_pause_ends_acts_and_the_view_does_not_restart() {
    for with_the_end in [true, false] {
        let later = Arc::new(AtomicU64::new(0));
        let (jump, mut step) = (Arc::clone(&later), 0);
        let presses = move |hands: Hands| -> Box<dyn FnMut(&str)> {
            *lock(&hands.does.in_place) = Some(placed(1));
            Box::new(move |frame| match step {
                0 if frame.contains("the view restarts when you pause") => {
                    jump.store(20_000, Ordering::Relaxed);
                    if with_the_end {
                        hands.press('3');
                    }
                    step = 1;
                }
                1 => {
                    if !with_the_end {
                        hands.press('3');
                    }
                    step = 2;
                }
                2 if frame.contains("How did each run go") => {
                    hands.press('q');
                    step = 3;
                }
                _ => {}
            })
        };
        let played = play(NEVER, presses, |since| {
            let (later, clock) = (later.load(Ordering::Relaxed), real(since));
            Clock {
                wall_ms: clock.wall_ms + later,
                steady_ms: clock.steady_ms + later,
            }
        });
        assert!(played.ended.is_ok());
        assert_eq!(played.handed, 0, "came with the end: {with_the_end}");
    }
}

#[test]
fn the_terminal_is_not_given_to_a_file_that_was_not_asked_its_version() {
    let mut step = 0;
    let restarts = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        *lock(&hands.does.in_place) = Some(placed(1));
        Box::new(move |frame| match step {
            0 if frame.contains("the view restarts when you pause") => {
                hands.does.moved.store(true, Ordering::Relaxed);
                hands.press('R');
                step = 1;
            }
            1 if frame.contains("fastgate did not restart: ") => {
                hands.press('q');
                step = 2;
            }
            _ => {}
        })
    };
    let played = play(NEVER, restarts, real);
    assert!(played.ended.is_ok());
    assert_eq!(played.handed, 0);
    let last = played.frames.last().expect("frames");
    let why = "the program in its place just changed";
    assert!(last.contains(why), "{last}");
}

/// The clock goes ten times as fast, so a restart that is still planned comes.
#[test]
fn the_restart_is_off_once_the_program_in_place_is_this_version_again() {
    let mut step = 0;
    let reverts = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        *lock(&hands.does.in_place) = Some(placed(1));
        Box::new(move |frame| {
            let offered = frame.contains("fastgate 0.1.231 is installed");
            match step {
                0 if offered => {
                    *lock(&hands.does.in_place) = None;
                    // A restart can fall due before the reader reports the change.
                    assert!(!hands.does.still_in_place());
                    step = 1;
                }
                1 if !offered || frame.contains("did not restart") => {
                    hands.press('q');
                    step = 2;
                }
                _ => {}
            }
        })
    };
    let played = play(NEVER, reverts, |since| {
        let mut clock = real(since);
        clock.steady_ms *= 10;
        clock
    });
    assert!(played.ended.is_ok());
    assert_eq!(played.handed, 0);
}

#[test]
fn r_without_another_program_in_place_says_why_and_hands_nothing_over() {
    let mut pressed_r = false;
    let presses = move |hands: Hands| -> Box<dyn FnMut(&str)> {
        Box::new(move |frame| {
            if frame.contains("dev-desktop") && !pressed_r {
                hands.press('R');
                pressed_r = true;
            } else if frame.contains("does not restart") {
                hands.press('q');
            }
        })
    };
    let played = play(NEVER, presses, real);
    assert!(played.ended.is_ok());
    assert_eq!(played.handed, 0);
}

/// One of each request, each after the one before it, so a new one does not compile without a
/// place here.
fn every_work() -> Vec<Work> {
    let after = |work: &Work| {
        Some(match work {
            Work::SaveTheme(_) => Work::ClearRam,
            Work::ClearRam => Work::ReadSetup,
            Work::ReadSetup => Work::SaveSetup {
                key: "theme".into(),
                picked: 1,
            },
            Work::SaveSetup { .. } => Work::TakeAdvice(vec!["build.linker".into()]),
            Work::TakeAdvice(_) => Work::ReadSettings,
            Work::ReadSettings => Work::ReadIntegrations,
            Work::ReadIntegrations => Work::ReadLists,
            Work::ReadLists => Work::ReadConfigFile("/no/such.yaml".into()),
            Work::ReadConfigFile(_) => Work::SaveSetting {
                layer: crate::catalogue::Layer::Global,
                key: "check-updates".into(),
                change: crate::catalogue::Change::Remove,
            },
            Work::SaveSetting { .. } => Work::Mark {
                project: "harbor".into(),
                key: "slow".into(),
                status: "addressed".into(),
                reason: None,
            },
            Work::Mark { .. } => return None,
        })
    };
    let first = Work::SaveTheme(crate::Scheme::Blue);
    std::iter::successors(Some(first), after).collect()
}

#[test]
fn each_save_holds_up_the_end_until_its_answer_and_nothing_else_does() {
    let mut saves = Vec::new();
    for work in every_work() {
        let source = Stories {
            read: Arc::default(),
            panics_at: NEVER,
            wanted: fastgate_status::RunsWanted::default(),
        };
        let (mut links, inbox) = Links::start(source, Arc::new(Does::default())).expect("threads");
        let mut screen = Frames {
            frames: Vec::new(),
            sent: Vec::new(),
            handed: 0,
            after: |_: &str| {},
        };
        let mut app = app();
        let (name, saving) = (format!("{work:?}"), work.saves());
        let effect = Effect::Work(work);
        app.count_saves(std::slice::from_ref(&effect));
        let quits = links.perform(effect, &mut screen).expect("it is sent");
        assert!(!quits);
        assert_eq!(links.holds_up().is_some(), saving, "{name}");
        assert_eq!(app.saving, usize::from(saving), "{name}");
        // The reader's mail is no answer.
        let answer = inbox
            .iter()
            .find(|mail| !matches!(mail, Mail::Document | Mail::Said(Msg::Updates(_))));
        let answer = links
            .message(answer.expect("an answer"))
            .expect("it goes on");
        app.take(answer.expect("a message"));
        assert!(links.holds_up().is_none(), "{name}");
        assert_eq!(app.saving, 0, "{name}");
        saves.extend(saving.then_some(name));
    }
    assert_eq!(saves.len(), 6, "{saves:?}");
}
