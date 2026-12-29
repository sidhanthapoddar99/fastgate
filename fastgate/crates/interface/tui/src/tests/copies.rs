//! What `c` sends and says.

use super::said;
use crate::app::{Effect, Notice, Work};
use crate::copy::Takes;
use crate::pages::{Copied, Page};
use crate::testing::{Stage, story};
use crate::theme::{Scheme, Theme};
use fastgate_status::Part;

fn sent(s: &Stage) -> Vec<&str> {
    let copies = s.did.iter().filter_map(|e| match e {
        Effect::Copy(text) => Some(text.as_str()),
        _ => None,
    });
    copies.collect()
}

#[test]
fn a_command_for_another_worktree_goes_there_first() {
    let mut s = Stage::new(story());
    s.press("3 >harbor down c");
    let text = "cd /home/dev/projects/harbor/.worktrees/slot-3 && fastgate run web";
    assert_eq!(sent(&s), [text]);
    let screen = s.screen(120, 40);
    assert!(
        screen.contains(
            "Sent to the clipboard. If paste gives nothing, hold Shift to select it here:"
        )
    );
    assert!(screen.contains(text), "{screen}");
    assert!(!screen.contains("copied"), "the terminal never answers");
    s.press("down");
    assert!(
        !s.screen(120, 40).contains("clipboard"),
        "until the next key"
    );
}

#[test]
fn a_terminal_without_a_clipboard_gets_the_text_to_select() {
    let mut s = Stage::reading().takes(Takes::Never);
    s.document(story());
    s.press("c");
    assert!(sent(&s).is_empty());
    assert!(
        s.screen(80, 24)
            .contains("This terminal cannot take a copy. Hold Shift to select it here:")
    );
    let mut s = Stage::reading().takes(Takes::Tmux);
    s.document(story());
    s.press("c");
    assert_eq!(sent(&s).len(), 1);
    assert!(s.screen(80, 24).contains("set -g set-clipboard on"));
}

#[test]
fn no_row_of_any_page_copies_a_command_that_cancels_a_run() {
    for page in Page::ALL {
        let mut s = Stage::new(story());
        s.press(&format!("{}", page.place() + 1));
        let app = s.app();
        let (cx, shown) = (app.cx().expect("a document"), app.shown.as_ref());
        let shown = shown.expect("a page");
        for at in 0..shown.fixed.items.len() {
            if let Copied::Text { text, .. } = shown.model.copy(&cx, at) {
                assert!(!text.contains("cancel"), "{page:?}: {text}");
                assert!(!text.chars().any(char::is_control), "{page:?}: {text}");
            }
        }
    }
}

#[test]
fn a_long_command_is_shown_with_its_end_marked() {
    let mut s = Stage::new(story());
    let text = format!("fastgate run {}", "long-name ".repeat(60).trim_end());
    s.app().notice = Some(Notice::Sent { text, note: None });
    let screen = s.screen(80, 24);
    let shown = screen.lines().rev().nth(1).expect("a line");
    assert!(shown.ends_with('…'), "{screen}");
    assert!(screen.lines().any(|l| l.contains("Sent to the clipboard")));
}

#[test]
fn a_saved_theme_shows_at_once_and_without_colour_it_says_why_not() {
    let mut s = Stage::new(story());
    // Setup's theme row opens its pop-up; the next theme is picked and saved.
    s.press("@Global / colours enter enter down enter");
    let blue = Scheme::ALL.iter().position(|s| *s == Scheme::Blue);
    let saved = Effect::Work(Work::SaveSetup {
        key: "theme".into(),
        picked: blue.expect("a theme"),
    });
    assert!(s.did.contains(&saved), "{:?}", s.did);
    assert_eq!(
        said(s.app()),
        "blue is saved. It does not show here, because NO_COLOR is set."
    );
    let exact = Theme::exact(Scheme::Violet);
    let mut s = Stage::new(story()).theme(exact);
    s.press("@Global / colours enter enter down enter");
    assert_eq!(said(s.app()), "blue is saved in ~/.fastgate/tui.toml.");
    assert_eq!(s.app().theme.scheme, Scheme::Blue);
}

#[test]
fn an_opened_run_of_a_worktree_that_is_gone_is_copied_without_its_folder() {
    let mut doc = story();
    if let Part::Read(c) = &mut doc.commands {
        c.runs.iter_mut().for_each(|r| r.worktree_gone = true);
    }
    let mut s = Stage::new(doc);
    s.press("3 >harbor / web enter enter c");
    let sent = sent(&s);
    assert!(sent[0].starts_with("fastgate "), "{sent:?}");
    let screen = s.screen(120, 40);
    assert!(screen.contains("Its worktree is gone"), "{screen}");
}
