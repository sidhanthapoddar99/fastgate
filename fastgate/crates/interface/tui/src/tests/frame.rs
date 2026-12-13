//! What stands around every page: the bars, the keys, the help, and what can be told apart
//! without colour.

use super::said;
use crate::app::Msg;
use crate::app::keys::{TABLE, Where};
use crate::testing::{HOME, NOW, Stage, blank, busy, committed, fits, fresh, sample, story};
use crate::theme::{Scheme, Theme};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Modifier;

#[test]
fn the_frame_matches_the_committed_screens() {
    let shot = |name: &str, keys: &str, size: (u16, u16)| {
        let mut s = Stage::new(story());
        s.styled(size.0, size.1);
        s.press(keys);
        let name = format!("{name}, {} by {}", size.0, size.1);
        (name, s.screen(size.0, size.1))
    };
    let (small, large) = ((80, 24), (120, 40));
    let mut late = Stage::new(story());
    late.wait(14_000);
    let mut reading = Stage::reading();
    reading.wait(6_000);
    committed(
        "shell",
        &[
            shot("the list of projects", "p", small),
            shot("the help", "2 ?", small),
            shot("the help", "2 ?", large),
            shot("a find", "2 / failed enter", small),
            shot("a copy", "2 c", small),
            ("a late document, 80 by 24".into(), late.screen(80, 24)),
            ("nothing read yet, 80 by 24".into(), reading.screen(80, 24)),
            shot("too small", "", (60, 18)),
        ],
    );
}

/// The recorded screens are text only, so a colour that changes shows here alone.
#[test]
fn every_page_keeps_its_colours() {
    let sum = |keys: &str, (width, height): (u16, u16)| {
        let mut stage = Stage::new(story()).theme(Theme::exact(Scheme::Violet));
        stage.styled(width, height);
        stage.press(keys);
        let buffer = stage.styled(width, height);
        let styles = buffer.content().iter().map(|cell| cell.style());
        let sum = styles.fold(0xcbf2_9ce4_8422_2325_u64, |sum, style| {
            let bytes = format!("{style:?}").into_bytes();
            let add = |sum: u64, byte| (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            bytes.into_iter().fold(sum, add)
        });
        let name = format!("{keys}, {width} by {height}");
        (name, format!("{sum:016x}\n"))
    };
    let pages = ["1", "2", "3", "4", "5", "6", "7", "2 enter", "2 ?"];
    let sums = pages
        .iter()
        .flat_map(|keys| [sum(keys, (80, 24)), sum(keys, (120, 40))]);
    committed("colours", &sums.collect::<Vec<_>>());
}

#[test]
fn every_page_and_every_layer_fits_at_every_size_in_every_theme() {
    for keys in [
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "2 enter",
        "2 enter enter",
        "p",
        "2 ?",
        "2 c",
    ] {
        fits(&story(), keys);
    }
    for doc in [sample(), blank(), fresh()] {
        for keys in ["1", "2", "3", "4", "5", "6", "7", "1 ?"] {
            fits(&doc, keys);
        }
    }
    for keys in ["2 end", "3 end", "4 end", "p end"] {
        fits(&busy(), keys);
    }
}

/// Every key the screen names changes the state or says something, wherever it is named.
#[test]
fn every_key_in_the_footer_and_in_the_help_does_something() {
    for (keys, place) in [
        ("2", Where::Page),
        ("1", Where::Page),
        ("7 down down", Where::Page),
        ("2 down", Where::Page),
        (
            "2 / slot-3 space failed space gate enter enter",
            Where::Opened,
        ),
        (
            "2 / slot-3 space failed space gate enter enter / panicked enter",
            Where::Opened,
        ),
        ("2 ?", Where::Help),
    ] {
        let start = || {
            let mut s = Stage::new(story());
            s.styled(80, 24);
            s.press(keys);
            s
        };
        let footer = start().screen(200, 24);
        let footer = footer.lines().last().expect("a footer").to_owned();
        for key in TABLE.iter().filter(|k| k.at.contains(&place)) {
            let named = format!(" {} ", key.name);
            let in_footer = format!("{footer} ").contains(&named);
            let in_help = !key.help.is_empty();
            if !in_footer && !in_help {
                continue;
            }
            let works = key.binds.iter().any(|(code, _)| {
                let mut s = start();
                let before = (s.screen(80, 24), s.did.len());
                s.key(*code, KeyModifiers::NONE);
                (s.screen(80, 24), s.did.len()) != before
            });
            assert!(works, "{keys}: {} does nothing", key.name);
        }
    }
}

#[test]
fn below_the_least_size_only_quitting_works() {
    let mut s = Stage::new(story());
    let before = s.screen(80, 24);
    let small = s.screen(60, 18);
    assert!(small.contains("at least 80 by 20"), "{small}");
    s.press("2 down / x p ? enter t s");
    assert_eq!(s.screen(80, 24), before);
    s.styled(60, 18);
    s.press("q");
    assert_eq!(s.did.last(), Some(&crate::app::Effect::Quit));
}

#[test]
fn the_page_bar_counts_what_needs_a_person_and_stays_whole() {
    let bar = |s: &Stage, w| s.screen(w, 24).lines().next().expect("a bar").to_owned();
    let mut s = Stage::new(story());
    let full = bar(&s, 120);
    assert!(
        full.contains("[1 Now ●3]") && full.contains("3 Errors ✗2"),
        "{full}"
    );
    assert!(
        full.contains("7 Setup !1") && full.ends_with("dev-desktop · 14:32:07"),
        "{full}"
    );
    let small = bar(&s, 80);
    assert!(
        small.contains("[1 Now] 2 Runs  3 Errors ✗2  4 Speed"),
        "{small}"
    );
    s.press("3");
    let small = bar(&s, 80);
    assert!(
        small.contains(" 2 Runs [3 Errors ✗2] 4 Speed  5"),
        "{small}"
    );
    s.press("1");
    s.document(fresh());
    assert!(bar(&s, 120).contains("3 Errors  4 Speed"));
    assert!(!bar(&s, 120).contains('✗'));
    s.document(blank());
    let unread = bar(&s, 120);
    assert!(
        unread.contains("1 Now ?") && unread.contains("3 Errors ?"),
        "{unread}"
    );
    s.document(story());
    s.press("3 p cswap enter");
    assert!(!bar(&s, 120).contains('✗'), "the counts follow the project");
}

#[test]
fn without_any_colour_everything_can_still_be_told_apart() {
    let mut s = Stage::new(story());
    s.press("2 down");
    let buffer = s.styled(120, 40);
    let bold = |x, y: u16| buffer[(x, y)].modifier.contains(Modifier::BOLD);
    let row = (0..40)
        .find(|y| buffer[(1, *y)].symbol() == "▌")
        .expect("the mark");
    assert!(
        bold(3, row) && !bold(3, row + 1),
        "the selected row is bold"
    );
    let text = s.screen(120, 40);
    assert!(text.contains("[2 Runs]"), "the open page has brackets");
    s.press("3 / rename enter enter / panicked enter");
    assert!(
        s.screen(120, 40).contains('▸'),
        "the current match has a mark"
    );
}

#[test]
fn the_selected_row_and_the_open_page_have_their_colours() {
    for scheme in Scheme::ALL {
        let t = Theme::exact(scheme);
        let mut s = Stage::new(story()).theme(t);
        s.press("2");
        let buffer = s.styled(120, 40);
        let row = (9..40)
            .find(|y| buffer[(1, *y)].symbol() == "▌")
            .expect("the mark");
        if let Some(behind) = t.selected().bg {
            assert!(
                (0..120).all(|x| buffer[(x, row)].bg == behind),
                "{}",
                scheme.name()
            );
        }
        let x = (0..120)
            .find(|x| buffer[(*x, 0)].symbol() == "2")
            .expect("the page");
        assert_eq!(Some(buffer[(x, 0)].bg), t.pill().bg, "{}", scheme.name());
    }
}

#[test]
fn the_help_gives_the_reason_for_each_part_that_is_unknown() {
    let mut s = Stage::new(blank());
    s.press("1 ?");
    let text = s.screen(120, 60);
    for part in [
        "The queue",
        "The machine",
        "fastgate's share",
        "The disks",
        "The local time",
    ] {
        let line = text.lines().find(|l| l.contains(part));
        assert!(
            line.is_some_and(|l| l.contains("the store is locked")),
            "{part}\n{text}"
        );
    }
    let mut s = Stage::new(story());
    s.press("1 ?");
    assert!(!s.screen(120, 60).contains("Not known right now"));
    s.press("pgdn pgdn pgdn pgdn");
    assert!(s.screen(80, 20).contains("quit"), "the end can be reached");
    s.press("esc");
    assert!(!s.screen(120, 40).contains("About this page"));
}

#[test]
fn paths_show_the_home_folder_short_and_the_story_starts_when_it_says() {
    let mut s = Stage::new(story());
    s.press("7");
    let screen = s.screen(120, 40);
    assert!(
        screen.contains("~/projects/fastgate/.worktrees/slot-3"),
        "{screen}"
    );
    assert!(!HOME.is_empty() && story().at_ms == NOW as u64);
}

#[test]
fn a_notice_stays_until_the_next_key_and_not_until_the_next_document() {
    let mut s = Stage::new(story());
    s.press("t");
    s.document(story());
    s.wait(2_000);
    assert!(said(s.app()).starts_with("Now shows"));
    s.send(Msg::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)));
    assert_eq!(said(s.app()), "");
}

/// A key can come after the window changed and before the message that says so.
#[test]
fn a_window_that_is_already_smaller_or_larger_is_drawn_without_a_fault() {
    use ratatui::{buffer::Buffer, layout::Rect};
    for keys in ["1", "2", "3", "4", "5", "6", "7", "2 enter", "p", "2 ?"] {
        let mut s = Stage::new(story());
        s.styled(120, 40);
        s.press(keys);
        let known = s.styled(120, 40);
        for (width, height) in [(80, 20), (1, 1), (119, 41), (200, 60)] {
            let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
            crate::shell::draw(s.app(), &mut buffer);
            let corner = (width.min(120) - 1, height.min(40) - 1);
            assert_eq!(buffer[corner], known[corner], "{keys}");
        }
    }
}
