//! Opening a setting's box: a first click on a row selects it, a second click or Enter opens it,
//! and a config file's row opens its text, read only, scrolled and its path copied.

use crate::app::Msg;
use crate::app::mode::Mode;
use crate::app::{Effect, Work};
use crate::pages::{Page, RowKey};
use crate::shell::layout::{Body, Piece};
use crate::testing::{Stage, story};
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

/// Tall enough for the project's files under its settings.
const SIZE: (u16, u16) = (160, 90);

/// The stage on `page`, drawn at [`SIZE`], its settings read.
fn on(page: Page) -> Stage {
    let mut stage = Stage::new(story());
    stage.app().page = page;
    stage.wait(0);
    stage.screen(SIZE.0, SIZE.1);
    stage
}

/// The first listed row whose key `wanted` takes, and the cell it is drawn at.
fn row(stage: &mut Stage, wanted: impl Fn(&RowKey) -> bool) -> (usize, (u16, u16)) {
    let app = stage.app();
    let shown = app.shown.as_ref().expect("the page lists rows");
    // Not the row already selected, whose click opens it.
    let selected = app.position();
    let at = (0..shown.keys().len())
        .filter(|at| Some(*at) != selected)
        .find(|at| shown.item(*at).is_some_and(|item| wanted(&item.key)))
        .expect("a row of that kind");
    let body = Body::of(app).expect("the page has a body");
    for boxed in &body.boxes {
        let inner = crate::widgets::panel::inner(boxed.area);
        if let Some(line) = boxed.lines.iter().position(|p| *p == Piece::Row(at)) {
            let y = inner.y + u16::try_from(line).expect("a line on screen");
            return (at, (inner.x + 1, y));
        }
    }
    panic!("row {at} is not drawn");
}

fn click(stage: &mut Stage, at: (u16, u16)) {
    stage.mouse(MouseEventKind::Down(MouseButton::Left), at);
}

fn is_setting(key: &RowKey) -> bool {
    key.as_setting().is_some()
}

#[test]
fn a_first_click_selects_a_row_and_a_second_click_opens_it() {
    let mut stage = on(Page::Project);
    let (at, cell) = row(&mut stage, is_setting);
    click(&mut stage, cell);
    assert!(matches!(stage.app().mode, Mode::Page), "only selected");
    assert_eq!(stage.app().position(), Some(at));
    click(&mut stage, cell);
    let Mode::Setting(page) = &stage.app().mode else {
        panic!("the second click opens it");
    };
    assert!(page.editor.is_some(), "the setting's editor");
}

#[test]
fn enter_opens_the_selected_row_and_a_click_outside_the_box_closes_it() {
    let mut stage = on(Page::Project);
    let (_, cell) = row(&mut stage, is_setting);
    click(&mut stage, cell);
    stage.press("enter");
    assert!(matches!(stage.app().mode, Mode::Setting(_)), "Enter opens");
    click(&mut stage, (0, 0));
    assert!(matches!(stage.app().mode, Mode::Page), "outside closes");
}

#[test]
fn a_file_row_opens_its_text_read_only_and_c_copies_its_path() {
    let mut stage = on(Page::Project);
    let (_, cell) = row(&mut stage, |k| k.as_file().is_some());
    click(&mut stage, cell);
    stage.press("enter");
    let path = stage.app().file_path().expect("the file's box is open");
    assert!(
        stage
            .did
            .contains(&Effect::Work(Work::ReadConfigFile(path.clone())))
    );
    let read = crate::testing::catalogue::text(&path);
    let first = read.clone().expect("the story has its text");
    let shown = stage.screen(SIZE.0, SIZE.1);
    assert!(shown.contains("Read only"), "{shown}");
    let line = first
        .lines()
        .find(|l| !l.trim().is_empty())
        .expect("a line");
    assert!(shown.contains(&format!("1  {line}")), "numbered: {shown}");
    // An answer for another file is not this box's.
    stage.send(Msg::ConfigFile {
        path: "/elsewhere.toml".into(),
        read: Ok("other".into()),
    });
    assert!(!stage.screen(SIZE.0, SIZE.1).contains("other"));
    stage.press("c");
    assert!(stage.did.contains(&Effect::Copy(path)), "{:?}", stage.did);
}

#[test]
fn a_file_that_could_not_be_read_says_why_and_a_long_one_scrolls() {
    let mut stage = on(Page::Project);
    let (_, cell) = row(&mut stage, |k| k.as_file().is_some());
    click(&mut stage, cell);
    stage.press("enter");
    let path = stage.app().file_path().expect("open");
    stage.send(Msg::ConfigFile {
        path: path.clone(),
        read: Err("it is gone".into()),
    });
    assert!(stage.screen(SIZE.0, SIZE.1).contains("it is gone"));
    let long: Vec<String> = (1..=200).map(|n| format!("line_{n}")).collect();
    stage.send(Msg::ConfigFile {
        path,
        read: Ok(long.join("\n")),
    });
    stage.press("pgdn down");
    let shown = stage.screen(SIZE.0, SIZE.1);
    assert!(!shown.contains("line_1 "), "scrolled: {shown}");
    stage.press("end");
    assert!(stage.screen(SIZE.0, SIZE.1).contains("line_200"));
    stage.press("home");
    assert!(stage.screen(SIZE.0, SIZE.1).contains("line_1 "));
}
