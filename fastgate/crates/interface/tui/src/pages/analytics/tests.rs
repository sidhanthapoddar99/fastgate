//! Analytics as a person sees it.

mod answers;
mod sources;

use crate::testing::{Stage, committed, fits, story};

/// The keys that open the page with every project as one: it stands over Improve in the menu and
/// has no digit.
const OPEN: &str = "8 esc up enter >*";

fn on(keys: &str) -> Stage {
    let mut stage = Stage::new(story());
    stage.styled(190, 60);
    stage.press(OPEN);
    stage.press(keys);
    stage
}

fn shown(stage: &mut Stage) -> String {
    stage.screen(190, 60)
}

/// The line of the screen that holds all of these.
fn line<'a>(screen: &'a str, with: &[&str]) -> &'a str {
    let found = screen.lines().find(|l| with.iter().all(|w| l.contains(w)));
    found.unwrap_or_else(|| panic!("no line has {with:?}:\n{screen}"))
}

#[test]
fn the_screens_are_as_committed() {
    let one = |name: &str, keys: &str, size: (u16, u16)| {
        let screen = on(keys).screen(size.0, size.1);
        (format!("{name} {}x{}", size.0, size.1), screen)
    };
    let tabs = ["summary", "compare", "waits", "reuse", "failures"];
    let mut screens = vec![one("summary", "", (80, 24))];
    for (at, name) in tabs.into_iter().enumerate() {
        let keys = vec!["tab"; at].join(" ");
        for size in [(120, 40), (190, 60)] {
            screens.push(one(name, &keys, size));
        }
    }
    screens.push(one("two versions", "tab w down enter", (120, 40)));
    let mut reading = Stage::new(story());
    reading.slow_analysis = true;
    reading.press(OPEN);
    let reading = reading.screen(120, 40);
    screens.push(("while the runs are read 120x40".into(), reading));
    committed("analytics", &screens);
}

#[test]
fn every_tab_fits_at_every_size() {
    for tabs in 0..5 {
        fits(&story(), &format!("{OPEN} {}", vec!["tab"; tabs].join(" ")));
    }
}
