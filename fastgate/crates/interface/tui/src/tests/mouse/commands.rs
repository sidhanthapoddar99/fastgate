//! A command under the mouse: every part of its text and its button light the whole command up,
//! say what a click does, and copy it.

use super::CLICK;
use crate::app::Effect;
use crate::testing::{Stage, story};
use crate::theme::{Scheme, Theme};
use ratatui::crossterm::event::MouseEventKind;
use ratatui::style::Modifier;

/// What the pop-up beside the mouse says.
const TIP: &str = "Click to copy";
/// So many filters that the command takes several lines in every box.
const FILTERS: [&str; 8] = [
    "alpha::first",
    "beta::second",
    "gamma::third",
    "delta::fourth",
    "epsilon::fifth",
    "zeta::sixth",
    "eta::seventh",
    "theta::eighth",
];

/// The story, its passed runs all with a command of several lines. Without colour, so the text
/// under the mouse is the only one underlined.
fn stage(keys: &str) -> Stage {
    let mut doc = story();
    let fastgate_status::Part::Read(c) = &mut doc.commands else {
        panic!("the document has its commands");
    };
    c.runs.retain(|run| run.result == "passed");
    for run in &mut c.runs {
        run.command = "run".into();
        let filters = FILTERS.iter().flat_map(|f| ["--filter", f]);
        run.args = Some(
            std::iter::once("web")
                .chain(filters)
                .map(str::to_owned)
                .collect(),
        );
    }
    let mut s = Stage::new(doc).theme(Theme::plain(Scheme::Violet));
    s.press(keys);
    s
}

/// Where a line of the screen shows a part of the command: from its first word to its last sign.
fn part(line: &str) -> Option<std::ops::Range<u16>> {
    let signs: Vec<char> = line.chars().collect();
    let words = || ["fastgate run web", "--filter"].iter().chain(&FILTERS);
    let from = (0..signs.len()).find(|x| {
        let rest: String = signs[*x..].iter().collect();
        words().any(|word| rest.starts_with(word))
    })?;
    let ends = |sign: &char| matches!(sign, '│' | '⧉');
    let inside: String = signs[from..].iter().take_while(|c| !ends(c)).collect();
    let to = from + inside.trim_end().chars().count();
    Some(u16::try_from(from).ok()?..u16::try_from(to).ok()?)
}

/// The cells that show a click takes them: the underlined ones. A few others always are.
fn lit(s: &Stage, size: (u16, u16)) -> Vec<(u16, u16)> {
    let buffer = s.styled(size.0, size.1);
    let cells = (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y)));
    let under = |at: &(u16, u16)| buffer[*at].modifier.contains(Modifier::UNDERLINED);
    cells.filter(under).collect()
}

fn copied(s: &mut Stage) -> Vec<String> {
    let did = std::mem::take(&mut s.did).into_iter();
    let copies = did.filter_map(|effect| match effect {
        Effect::Copy(text) => Some(text),
        _ => None,
    });
    copies.collect()
}

/// The cell where `text` first stands on the screen.
fn place(screen: &str, text: &str) -> (u16, u16) {
    let mut lines = screen.lines().zip(0u16..);
    let found = lines.find_map(|(line, y)| {
        let x = line[..line.find(text)?].chars().count();
        Some((u16::try_from(x).ok()?, y))
    });
    found.unwrap_or_else(|| panic!("no {text:?} on\n{screen}"))
}

/// The cell of the first copy icon of a command on the screen.
fn icon(screen: &str) -> (u16, u16) {
    place(screen, "⧉ c")
}

#[test]
fn every_line_of_a_command_lights_all_of_it_and_a_click_there_copies_it() {
    // A run's Details, and an opened run.
    for (keys, size) in [
        ("3 >harbor down", (200, 60)),
        ("3 >harbor down enter", (120, 50)),
    ] {
        let mut s = stage(keys);
        let screen = s.screen(size.0, size.1);
        s.press("c");
        let keyed = copied(&mut s);
        assert_eq!(keyed.len(), 1, "{keys}");
        let head = screen
            .lines()
            .position(|line| line.contains("│ Run it again ") || line.contains("╭ Run it again "));
        let below = screen
            .lines()
            .zip(0u16..)
            .skip(head.expect("its heading") + 1);
        let text: Vec<_> = below
            .map_while(|(line, y)| Some((y, part(line)?)))
            .collect();
        assert!(text.len() > 1, "{keys}: {screen}");
        let whole = text
            .iter()
            .flat_map(|(y, xs)| xs.clone().map(move |x| (x, *y)));
        // The button lights with the text it copies.
        let (sign, y) = icon(&screen);
        let whole: Vec<(u16, u16)> = whole.chain((sign..sign + 3).map(|x| (x, y))).collect();
        let before = lit(&s, size);
        assert!(before.iter().all(|at| !whole.contains(at)), "{keys}");
        for (y, xs) in &text {
            for x in [xs.start, xs.end - 1] {
                s.mouse(MouseEventKind::Moved, (x, *y));
                let shown = s.screen(size.0, size.1);
                assert!(shown.contains(TIP), "{keys} {x},{y}:\n{shown}");
                // The pop-up beside the mouse covers a part, and every other cell is lit.
                let mut lit = lit(&s, size);
                lit.retain(|at| !before.contains(at));
                assert!(lit.iter().all(|at| whole.contains(at)), "{keys}: {shown}");
                for (row, _) in &text {
                    assert!(
                        lit.iter().any(|at| at.1 == *row),
                        "{keys}: line {row}\n{shown}"
                    );
                }
                s.mouse(CLICK, (x, *y));
                assert_eq!(copied(&mut s), keyed, "{keys} {x},{y}");
            }
        }
        // One cell beside the text is no part of it.
        let (y, xs) = &text[0];
        s.mouse(MouseEventKind::Moved, (xs.start - 1, *y));
        assert_eq!(lit(&s, size), before, "{keys}");
        assert!(!s.screen(size.0, size.1).contains(TIP), "{keys}");
    }
}

#[test]
fn the_icon_on_the_edge_of_an_opened_run_s_box_copies_too() {
    let mut s = stage("3 >harbor down enter");
    let screen = s.screen(120, 50);
    let at = icon(&screen);
    let edge = screen.lines().nth(usize::from(at.1)).expect("its line");
    assert!(
        edge.contains("╭ Run it again") && edge.contains("Run ID "),
        "a box of its own\n{screen}"
    );
    let before = lit(&s, (120, 50)).len();
    s.mouse(MouseEventKind::Moved, at);
    assert!(s.screen(120, 50).contains(TIP));
    assert!(lit(&s, (120, 50)).len() > before, "its text is lit with it");
    s.mouse(CLICK, at);
    assert_eq!(copied(&mut s).len(), 1);
}

#[test]
fn a_command_in_a_pop_up_is_copied_by_a_click_and_the_box_stays() {
    let mut s = Stage::new(story()).theme(Theme::plain(Scheme::Violet));
    // The first row of Global whose words name a command.
    s.press("@Global enter");
    for _ in 0..40 {
        s.press("down enter");
        if s.screen(120, 40).contains('⧉') {
            break;
        }
        // A field lets the keys go first, and then its box closes.
        while matches!(s.app().mode, crate::app::mode::Mode::Setting(_)) {
            s.press("esc");
        }
    }
    let at = icon(&s.screen(120, 40));
    s.mouse(MouseEventKind::Moved, at);
    assert!(s.screen(120, 40).contains(TIP));
    s.mouse(CLICK, at);
    assert_eq!(copied(&mut s).len(), 1);
    assert!(matches!(s.app().mode, crate::app::mode::Mode::Setting(_)));
}

#[test]
fn the_id_and_its_icon_light_up_together_and_a_click_on_either_copies_it() {
    // In a run's Details, and on the edge of an opened run's box.
    for (keys, size) in [
        ("3 >harbor down", (160, 60)),
        ("3 >harbor down enter", (120, 50)),
    ] {
        let mut s = stage(keys);
        s.press("i");
        let keyed = copied(&mut s);
        let [id] = keyed.as_slice() else {
            panic!("{keys}: {keyed:?}");
        };
        let screen = s.screen(size.0, size.1);
        let ((text, y), (sign, _)) = (place(&screen, id), place(&screen, "⧉ i"));
        let both = (text..text + 12).chain(sign..sign + 3);
        let both: Vec<(u16, u16)> = both.map(|x| (x, y)).collect();
        let before = lit(&s, size);
        assert!(both.iter().all(|at| !before.contains(at)), "{keys}");
        for x in [text, text + 11, sign, sign + 2] {
            s.mouse(MouseEventKind::Moved, (x, y));
            assert!(s.screen(size.0, size.1).contains(TIP), "{keys} {x},{y}");
            let mut lit = lit(&s, size);
            lit.retain(|at| !before.contains(at));
            assert_eq!(lit, both, "{keys} {x},{y}");
            s.mouse(CLICK, (x, y));
            assert_eq!(copied(&mut s), keyed, "{keys} {x},{y}");
        }
        s.mouse(MouseEventKind::Moved, (text - 1, y));
        assert_eq!(lit(&s, size), before, "{keys}");
    }
}

#[test]
fn the_smallest_window_shows_the_id_of_an_opened_run_with_every_icon() {
    let (width, height) = crate::shell::layout::LEAST;
    let theme = || Theme::plain(Scheme::Violet);
    for (theme, icons) in [
        (theme(), ["⧉ i", "⧉ c"]),
        (theme().on_console(), ["[copy] i", "[copy] c"]),
    ] {
        let mut s = stage("3 >harbor down enter").theme(theme);
        s.press("i");
        let id = copied(&mut s).swap_remove(0);
        let screen = s.screen(width, height);
        let edge = usize::from(place(&screen, &id).1);
        let edge = screen.lines().nth(edge).expect("its line");
        for icon in icons {
            assert!(edge.contains(icon), "{icon}\n{screen}");
        }
    }
}
