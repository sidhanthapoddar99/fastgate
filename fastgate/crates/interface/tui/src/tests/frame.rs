//! What stands around every page: the bars, the keys, the help, and what can be told apart
//! without colour.

use super::said;
use crate::app::Msg;
use crate::app::keys::{TABLE, Where};
use crate::testing::{HOME, NOW, Stage, blank, busy, committed, fits_in, fresh, sample, story};
use crate::theme::{Role, Scheme, Theme};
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
            shot("the help", "3 >harbor ?", small),
            shot("the help", "3 >harbor ?", large),
            shot("a find", "3 >harbor / failed enter", small),
            shot("a copy", "3 >harbor c", small),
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
    let pages = [
        "1",
        "3 >harbor",
        "4",
        "5",
        "6",
        "8",
        "9",
        "3 >harbor enter",
        "3 >harbor ?",
    ];
    let sums = pages
        .iter()
        .flat_map(|keys| [sum(keys, (80, 24)), sum(keys, (120, 40))]);
    committed("colours", &sums.collect::<Vec<_>>());
}

/// Every page and every layer fits at every size in `theme`.
fn everything_fits_in(theme: Theme) {
    for keys in [
        "1",
        "3 >harbor",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "@Global",
        "3 >harbor enter",
        "3 >harbor enter enter",
        "p",
        "3 >harbor ?",
        "3 >harbor c",
    ] {
        fits_in(theme, &story(), keys);
    }
    for doc in [sample(), blank(), fresh()] {
        // In force reads the settings, not the document, so Global stands for the settings here.
        for keys in ["1", "3 >harbor", "4", "5", "6", "7", "8", "@Global", "1 ?"] {
            fits_in(theme, &doc, keys);
        }
    }
    for keys in ["3 >harbor end", "4 end", "5 end", "3 end"] {
        fits_in(theme, &busy(), keys);
    }
}

// One test for each way a page is drawn, so they run side by side.

#[test]
fn everything_fits_in_colours_of_its_own() {
    everything_fits_in(Theme::exact(Scheme::Violet));
}

#[test]
fn everything_fits_in_the_terminals_own_colours() {
    everything_fits_in(Theme::exact(Scheme::Terminal));
}

#[test]
fn everything_fits_without_colour() {
    everything_fits_in(Theme::plain(Scheme::Violet));
}

/// Every key the screen names changes the state or says something, wherever it is named.
#[test]
fn every_key_in_the_footer_and_in_the_help_does_something() {
    for (keys, place) in [
        ("3 >harbor", Where::Page),
        ("1", Where::Page),
        ("9 down down", Where::Page),
        ("3 >harbor down", Where::Page),
        (
            "3 >harbor / slot-3 space failed space gate enter enter",
            Where::Opened,
        ),
        (
            "3 >harbor / slot-3 space failed space gate enter enter / panicked enter",
            Where::Opened,
        ),
        ("3 >harbor ?", Where::Help),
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
    s.press("3 >harbor down / x n ? enter t s");
    assert_eq!(s.screen(80, 24), before);
    s.styled(60, 18);
    s.press("q");
    assert_eq!(s.did.last(), Some(&crate::app::Effect::Quit));
}

/// The side menu's entries at this size, each with its words joined by one space.
fn menu(s: &Stage, width: u16, height: u16) -> Vec<String> {
    let screen = s.screen(width, height);
    // Under the head and the menu's top edge.
    let entries = screen.lines().skip(2).filter_map(|line| {
        let inside = line.split('│').nth(1)?;
        let words: Vec<&str> = inside.split_whitespace().collect();
        (!words.is_empty()).then(|| words.join(" "))
    });
    entries.take_while(|e| !e.starts_with('╰')).collect()
}

#[test]
fn the_menu_counts_what_needs_a_person_and_stays_whole() {
    let mut s = Stage::new(story());
    let full = menu(&s, 120, 36);
    for entry in [
        "▌Now ●3 1",
        "Errors ✗2 4",
        "Recent 2",
        "Global !1 ·",
        "Activity 7",
        "Help ?",
    ] {
        assert!(full.iter().any(|e| e == entry), "{entry} in {full:?}");
    }
    let head = s
        .screen(120, 36)
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    assert!(
        head.ends_with("dev-desktop     Sat 12 Dec  14:32:07"),
        "{head}"
    );
    let small = menu(&s, 80, 24);
    for entry in ["▌1 ●3", "2", "3", "4 ✗2", "· !1", "?"] {
        assert!(small.iter().any(|e| e == entry), "{entry} in {small:?}");
    }
    s.press("4");
    assert!(
        menu(&s, 80, 24).iter().any(|e| e == "▌4 ✗2"),
        "the open page keeps its count"
    );
    s.press("1");
    s.document(fresh());
    let calm = menu(&s, 120, 36);
    assert!(calm.iter().any(|e| e == "Errors 4"), "{calm:?}");
    assert!(!calm.concat().contains('✗'));
    s.document(blank());
    let unread = menu(&s, 120, 36);
    assert!(
        unread.iter().any(|e| e == "▌Now ? 1") && unread.iter().any(|e| e == "Errors ? 4"),
        "{unread:?}"
    );
    s.document(story());
    assert!(menu(&s, 120, 36).iter().any(|e| e == "Errors ✗2 4"));
    s.press("3 >lumen");
    let inside = menu(&s, 120, 36);
    for entry in ["Now ●3 1", "Errors ✗2 4", "Vulnerable !2 ·"] {
        let kept = inside.iter().any(|e| e == entry);
        assert!(kept, "{entry} counts every project: {inside:?}");
    }
}

#[test]
fn without_any_colour_everything_can_still_be_told_apart() {
    let mut s = Stage::new(story());
    s.press("3 >harbor down");
    let buffer = s.styled(120, 40);
    let bold = |x, y: u16| buffer[(x, y)].modifier.contains(Modifier::BOLD);
    // The list's mark, right of the menu's own.
    let (x, row) = (3..40)
        .find_map(|y| {
            (24..120)
                .find(|x| buffer[(*x, y)].symbol() == "▌")
                .map(|x| (x, y))
        })
        .expect("the mark");
    assert!(
        bold(x + 1, row) && !bold(x + 1, row + 1),
        "the selected row is bold"
    );
    let text = s.screen(120, 40);
    assert!(text.contains("│▌Runs"), "the open page has its mark");
    s.press("4 >harbor / rename enter enter / panicked enter");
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
        s.press("3 >harbor");
        let buffer = s.styled(120, 40);
        let (x, row) = (3..40)
            .find_map(|y| {
                (24..120)
                    .find(|x| buffer[(*x, y)].symbol() == "▌")
                    .map(|x| (x, y))
            })
            .expect("the mark");
        let edge = (x..120)
            .find(|e| buffer[(*e, row)].symbol() == "│")
            .expect("the box's edge");
        let open = (1..40)
            .find(|y| buffer[(2, *y)].symbol() == "▌")
            .expect("the open page");
        if let Some(behind) = t.selected().bg {
            assert!(
                // The box keeps one cell of its own ground inside its edge.
                (x..edge - 1).all(|x| buffer[(x, row)].bg == behind),
                "the row to the box's edge in {}",
                scheme.name()
            );
            assert_ne!(
                buffer[(4, open)].bg,
                behind,
                "the open page has only its mark while the page has the keys in {}",
                scheme.name()
            );
        }
        assert_eq!(
            Some(buffer[(2, open)].fg),
            t.style(Role::Dim).fg,
            "{}",
            scheme.name()
        );
        s.press("esc esc");
        let buffer = s.styled(120, 40);
        if let Some(behind) = t.selected().bg {
            assert_eq!(
                buffer[(4, open)].bg,
                behind,
                "the open page has the ground while the menu has the keys in {}",
                scheme.name()
            );
        }
        assert_eq!(
            Some(buffer[(2, open)].fg),
            t.style(Role::Accent).fg,
            "{}",
            scheme.name()
        );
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
    assert!(!s.screen(120, 40).contains("About Now"));
}

#[test]
fn paths_show_the_home_folder_short_and_the_story_starts_when_it_says() {
    let mut s = Stage::new(story());
    s.press("9");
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
    for keys in [
        "1",
        "3 >harbor",
        "4",
        "5",
        "6",
        "8",
        "9",
        "3 >harbor enter",
        "p",
        "3 >harbor ?",
    ] {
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
