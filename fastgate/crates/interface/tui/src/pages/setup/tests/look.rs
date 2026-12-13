//! The row of the theme, and that Enter belongs to it alone.

use super::{line, stage};
use crate::testing::{Stage, story};
use crate::theme::Scheme;

/// To the row of the theme, under the five abilities.
const THEME: &str = "down down down down down";

#[test]
fn enter_steps_through_the_six_themes_and_back_on_its_own_row() {
    let mut stage = stage(story(), THEME, 120, 40);
    let mut seen = Vec::new();
    for _ in 0..6 {
        seen.push(stage.app().theme.scheme.name());
        let shown = stage.screen(120, 40);
        let name = format!("{}, {} of 6", seen[seen.len() - 1], seen.len());
        assert!(line(&shown, "▌ theme").contains(&name), "{shown}");
        assert!(shown.contains("Enter change theme"), "{shown}");
        stage.press("enter");
    }
    assert_eq!(seen, Scheme::ALL.map(Scheme::name));
    assert_eq!(stage.app().theme.scheme, Scheme::Violet);
}

#[test]
fn on_any_other_row_enter_does_nothing_and_is_not_offered() {
    for keys in ["", "down", "/ budget enter", "end"] {
        let mut stage = stage(story(), keys, 120, 40);
        let screen = stage.screen(120, 40);
        assert!(!screen.contains("Enter change"), "{keys}\n{screen}");
        stage.press("enter");
        assert_eq!(stage.app().theme.scheme, Scheme::Violet, "{keys}");
        assert!(!format!("{:?}", stage.did).contains("SaveTheme"), "{keys}");
    }
}

#[test]
fn the_theme_row_shows_a_sample_and_says_when_no_colour_can_show() {
    for width in [80, 120] {
        let shown = stage(story(), "", width, 24).screen(width, 24);
        assert!(
            line(&shown, "theme  ").contains("✓ ✗ ! ▌ ···░░░▓▓▓███▒▒▒"),
            "{shown}"
        );
    }
    let mut plain = Stage::new(story());
    plain.press("7");
    plain.press(THEME);
    plain.press("enter");
    let shown = plain.screen(120, 40);
    assert!(
        shown.contains("blue, 2 of 6") && shown.contains("NO_COLOR hides"),
        "{shown}"
    );
}
