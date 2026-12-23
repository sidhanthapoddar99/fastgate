use crate::pages::Page;
use crate::shell::layout::Frame;
use crate::testing::{Stage, story};

fn on(page: Page) -> Stage {
    let mut stage = Stage::new(story());
    stage.app().page = page;
    // A new document makes the page again, as it does in the view.
    stage.document(story());
    stage
}

fn plans() -> Vec<Page> {
    let soon = Page::ALL.into_iter().filter(|page| page.is_soon());
    soon.collect()
}

/// The screen right of the menu, from the title to the line above the keys.
fn page_of(screen: &str) -> String {
    let frame = Frame::of((120, 40));
    let rows = screen.lines().skip(usize::from(frame.title.y));
    let rows = rows.take(usize::from(frame.notice.y - frame.title.y));
    let cut = rows.map(|line| line.chars().skip(usize::from(frame.title.x)));
    cut.map(|line| line.collect::<String>().trim_end().to_owned() + "\n")
        .collect()
}

#[test]
fn a_plan_says_what_comes_and_shows_nothing_that_reads_as_a_result() {
    let plans = plans();
    let named = [
        Page::RemoteCi,
        Page::Analytics,
        Page::SlopGuard,
        Page::CodeQuality,
    ];
    assert_eq!(plans, named);
    for page in plans {
        let mut stage = on(page);
        let screen = stage.screen(120, 40);
        let shown = page_of(&screen);
        assert!(shown.contains(page.title()), "{page:?}\n{screen}");
        assert!(shown.contains(page.question()), "{page:?}\n{screen}");
        assert!(shown.contains("Coming soon"), "{page:?}\n{screen}");
        let number = shown.chars().find(char::is_ascii_digit);
        assert_eq!(number, None, "{page:?} shows a number\n{screen}");
        let keys = screen.lines().last().unwrap_or_default();
        for key in ["p project", "t range", "/ find", "c copy"] {
            assert!(!keys.contains(key), "{page:?} offers {key}: {keys}");
        }
        assert_eq!(page.key(), None, "a page with no content takes no digit");
        let before = stage.app().scope.range;
        stage.press("t");
        assert_eq!(stage.app().scope.range, before);
    }
}

#[test]
fn the_screens_are_as_committed() {
    let mut screens = Vec::new();
    for page in plans() {
        let name = page.title().to_lowercase();
        for (width, height) in [(80, 24), (120, 40)] {
            let screen = on(page).screen(width, height);
            screens.push((format!("{name}, {width} by {height}"), screen));
        }
    }
    crate::testing::committed("soon", &screens);
}
