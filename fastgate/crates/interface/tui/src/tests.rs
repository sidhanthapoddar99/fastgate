//! The whole view as a person uses it: keys in, state and text out. They say how the keys, the
//! selection and the frame behave, whatever a page looks like.

mod back;
mod beside;
mod copies;
mod details;
mod dots;
mod filters;
mod frame;
mod late;
mod levels;
mod logs;
mod menu;
mod mouse;
mod place;
mod projects;
mod restart;
mod selection;
mod shape;

use crate::app::{App, Notice};
use crate::pages::Page;
use crate::testing::Stage;

/// The selected row's identity, such as `run:…`.
fn chosen(stage: &mut Stage) -> String {
    let app = stage.app();
    let row = app.position().expect("a row is selected");
    let item = app.shown.as_ref().and_then(|s| s.item(row));
    item.expect("the row is listed").key.0.clone()
}

/// The identities of the listed rows, in order.
fn listed(stage: &mut Stage) -> Vec<String> {
    let shown = stage.app().shown.as_ref().expect("a page is shown");
    (0..shown.rows.len())
        .filter_map(|row| Some(shown.item(row)?.key.0.clone()))
        .collect()
}

fn said(app: &App) -> &str {
    match &app.notice {
        Some(Notice::Said(text) | Notice::Failed(text) | Notice::Hover(text)) => text,
        Some(Notice::ClearRam) => "Clear idle Rust builds from RAM? [y/N]",
        Some(Notice::Sent { text, .. }) => text,
        None => "",
    }
}

/// Where a person is: the page, the project and the find text.
fn place(stage: &mut Stage) -> (Page, Option<String>, String) {
    let app = stage.app();
    (
        app.page,
        app.scope.project().map(str::to_owned),
        app.state().find.clone(),
    )
}
