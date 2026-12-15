use super::draw::{text, wrap};
use super::*;
use crate::theme::{Scheme, Theme};

fn choice(key: &str, options: &[&str], recommended: usize, picked: usize) -> Choice {
    Choice {
        key: key.to_owned(),
        title: format!("The {key}"),
        helps: "Helps here. Costs that.".to_owned(),
        options: options.iter().map(|o| (*o).to_owned()).collect(),
        recommended,
        picked,
        theme: false,
    }
}

fn form() -> Form {
    let mut theme = choice("theme", &["violet", "blue", "dark"], 0, 0);
    theme.theme = true;
    Form::new(vec![
        theme,
        choice("insights", &["on", "off"], 0, 1),
        choice("cpu", &["25%", "50%", "10%"], 0, 0),
    ])
}

#[test]
fn up_and_down_go_round_the_choices() {
    let mut form = form();
    assert_eq!(form.at(), 0);
    assert_eq!(form.step(Move::Up), Step::Stay);
    assert_eq!(form.at(), 2, "up from the first goes to the last");
    form.step(Move::Down);
    assert_eq!(form.at(), 0);
    form.step(Move::Down);
    assert_eq!(form.at(), 1);
}

#[test]
fn next_and_back_change_only_the_choice_with_the_keys_and_go_round() {
    let mut form = form();
    form.step(Move::Down);
    form.step(Move::Next);
    assert_eq!(form.choices[1].picked, 0, "off then on");
    form.step(Move::Next);
    assert_eq!(form.choices[1].picked, 1, "and round again");
    form.step(Move::Back);
    assert_eq!(form.choices[1].picked, 0);
    assert_eq!(form.choices[0].picked, 0, "another choice stays");
    assert_eq!(form.choices[2].picked, 0);
}

#[test]
fn recommended_puts_every_choice_back_and_save_and_leave_end_the_form() {
    let mut form = form();
    form.step(Move::Next);
    assert_eq!(
        form.scheme(),
        Some(Scheme::Blue),
        "the screen draws in the picked theme"
    );
    assert_eq!(form.step(Move::Recommended), Step::Stay);
    assert!(form.choices.iter().all(|c| c.picked == c.recommended));
    assert_eq!(form.scheme(), Some(Scheme::Violet));
    assert_eq!(form.step(Move::Save), Step::Save);
    assert_eq!(form.step(Move::Leave), Step::Leave);
}

#[test]
fn a_choice_whose_index_is_past_its_options_is_dropped_and_an_empty_form_takes_every_move() {
    let mut form = Form::new(vec![
        choice("bad", &["one"], 3, 0),
        choice("none", &[], 0, 0),
    ]);
    assert!(form.choices.is_empty());
    for asked in [
        Move::Up,
        Move::Down,
        Move::Next,
        Move::Back,
        Move::Recommended,
    ] {
        assert_eq!(form.step(asked), Step::Stay);
    }
}

#[test]
fn a_theme_name_that_is_no_theme_draws_none() {
    let mut theme = choice("theme", &["pink"], 0, 0);
    theme.theme = true;
    assert_eq!(Form::new(vec![theme]).scheme(), None);
}

#[test]
fn the_screen_shows_each_choice_its_options_the_recommended_one_and_the_plan() {
    let mut form = form();
    form.step(Move::Down);
    let plan = vec!["fastgate.toml: general.show-insights = false".to_owned()];
    let shown = text(&form, &plan, &Theme::exact(Scheme::Violet), 80, 30);
    assert!(shown.contains(" fastgate setup"), "{shown}");
    assert!(
        shown.contains(" › The insights"),
        "the choice with the keys: {shown}"
    );
    assert!(shown.contains("   The theme"), "{shown}");
    assert!(shown.contains("○ on (recommended)   ● off"), "{shown}");
    assert!(shown.contains("Helps here. Costs that."), "{shown}");
    assert!(shown.contains(" Saving writes"), "{shown}");
    assert!(
        shown.contains("    fastgate.toml: general.show-insights = false"),
        "{shown}"
    );
}

#[test]
fn a_short_screen_scrolls_so_the_choice_with_the_keys_shows_whole() {
    let mut form = form();
    form.step(Move::Up);
    let shown = text(&form, &[], &Theme::exact(Scheme::Violet), 80, 6);
    assert!(shown.contains(" › The cpu"), "{shown}");
    assert!(shown.contains("● 25% (recommended)"), "{shown}");
    assert!(shown.contains("Helps here."), "{shown}");
}

#[test]
fn options_wrap_between_options_and_text_between_words() {
    let many: Vec<&str> = vec![
        "violet", "blue", "green", "dark", "grey", "terminal", "night",
    ];
    let form = Form::new(vec![choice("theme", &many, 0, 0)]);
    let shown = text(&form, &[], &Theme::exact(Scheme::Violet), 40, 20);
    assert!(shown.lines().all(|l| l.chars().count() <= 40), "{shown}");
    assert!(shown.contains("○ night"), "the last option shows: {shown}");
    assert_eq!(wrap("one two three", 10), vec!["one two", "three"]);
    assert_eq!(wrap("", 10), vec![String::new()]);
    assert_eq!(
        wrap("averyveryverylongword x", 10),
        vec!["averyveryverylongword", "x"]
    );
}
