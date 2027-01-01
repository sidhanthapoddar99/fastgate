//! The detail stands beside the list where the list keeps its core columns, and under it where it
//! does not, by one rule for every page. Under the list, the wheel scrolls the box under the
//! pointer.

use crate::pages::Page;
use crate::shell::layout::{Body, beside};
use crate::testing::{Stage, committed, quiet, story};
use ratatui::crossterm::event::MouseEventKind;
use ratatui::layout::Rect;

/// The pages whose lists need more than a narrow form, with the keys that open them.
const PAGES: [(Page, &str); 3] = [
    (Page::Runs, "3 >harbor"),
    (Page::Errors, "4 >harbor"),
    (Page::Speed, "5 >harbor"),
];
const SIZES: [(u16, u16); 3] = [(80, 40), (150, 45), (220, 60)];

fn opened(keys: &str, (width, height): (u16, u16)) -> Stage {
    let mut stage = Stage::new(story());
    stage.styled(width, height);
    stage.press(keys);
    stage
}

/// The list's box and the detail's.
fn parts(stage: &mut Stage) -> (Rect, Rect) {
    let body = Body::of(stage.app()).expect("a page");
    let list = body.boxes.last().expect("a list").area;
    (list, body.detail)
}

#[test]
fn the_detail_stands_beside_only_a_list_that_keeps_its_core_columns() {
    let mut screens = Vec::new();
    for (page, keys) in PAGES {
        for size in SIZES {
            let mut stage = opened(keys, size);
            let (list, detail) = parts(&mut stage);
            let side = detail.x > list.x;
            let page_width = crate::shell::layout::Frame::of(size).page.width;
            assert_eq!(side, beside(page_width, page, true), "{page:?} at {size:?}");
            // Beside, the list's cells inside its box hold its core columns.
            let inside = list.width.saturating_sub(crate::widgets::panel::SIDES);
            assert!(!side || inside >= page.least_list(), "{page:?} at {size:?}");
            let name = format!("{page:?} at {} by {}", size.0, size.1);
            screens.push((name, stage.screen(size.0, size.1)));
        }
    }
    committed("beside", &screens);
}

#[test]
fn each_of_the_three_pages_stands_under_its_list_at_one_size_and_beside_it_at_another() {
    for (page, keys) in PAGES {
        let sides: Vec<bool> = SIZES
            .iter()
            .map(|size| {
                let (list, detail) = parts(&mut opened(keys, *size));
                detail.x > list.x
            })
            .collect();
        assert_eq!(sides.first(), Some(&false), "{page:?} at 80 is under");
        assert_eq!(sides.last(), Some(&true), "{page:?} at 220 is beside");
    }
}

/// The text inside an area of the screen.
fn inside(screen: &str, area: Rect) -> String {
    let rows = screen
        .lines()
        .skip(usize::from(area.y))
        .take(usize::from(area.height));
    let cut = |l: &str| -> String {
        let cells = l.chars().skip(usize::from(area.x));
        cells.take(usize::from(area.width)).collect()
    };
    rows.map(cut).collect::<Vec<_>>().join("\n")
}

#[test]
fn under_the_list_the_wheel_scrolls_the_box_under_the_pointer() {
    let size = (100, 40);
    // Without the box of what runs, so the detail is longer than its own box.
    let mut stage = Stage::new(quiet(story()));
    stage.styled(size.0, size.1);
    stage.press("3 >harbor");
    let (list, detail) = parts(&mut stage);
    assert!(detail.y > list.y, "the detail stands under the list");
    let middle = |r: Rect| (r.x + r.width / 2, r.y + r.height / 2);
    // Over the detail: its lines move, the selected row stays.
    let row = stage.app().position();
    let before = inside(&stage.screen(size.0, size.1), detail);
    stage.mouse(MouseEventKind::ScrollDown, middle(detail));
    let after = inside(&stage.screen(size.0, size.1), detail);
    assert_ne!(before, after, "the detail scrolls");
    assert_eq!(stage.app().position(), row, "the list stays");
    // Over the list: the selection moves, and the detail is the next row's.
    stage.mouse(MouseEventKind::ScrollDown, middle(list));
    assert_ne!(stage.app().position(), row, "the list moves");
}
