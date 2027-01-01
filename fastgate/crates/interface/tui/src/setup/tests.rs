use super::draw::{text, wrap};
use super::*;
use crate::theme::{Scheme, Theme};
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

fn choice(key: &str, options: &[&str], recommended: usize, picked: usize) -> Choice {
    Choice {
        key: key.to_owned(),
        title: format!("The {key}"),
        short: key.to_owned(),
        helps: "Helps here. Costs that.".to_owned(),
        shows: "On this machine".to_owned(),
        options: options
            .iter()
            .map(|o| Opt {
                label: (*o).to_owned(),
                says: format!("Picking {o} means this."),
                sketch: None,
                row: None,
                warns: false,
            })
            .collect(),
        recommended,
        picked,
        theme: false,
    }
}

fn form() -> Form {
    let mut theme = choice("theme", &["violet", "blue", "dark"], 0, 0);
    theme.theme = true;
    let mut cpu = choice("cpu", &["25%", "50%", "10%"], 0, 0);
    cpu.options[0].sketch = Some(Sketch::Meter(Meter {
        marks: None,
        filled: 12,
        taken: 0,
        whole: 16,
        filled_is: "12 cores for tests".to_owned(),
        taken_is: String::new(),
        rest_is: "4 kept free".to_owned(),
    }));
    Form::new(vec![theme, choice("insights", &["on", "off"], 0, 1), cpu])
}

fn welcome() -> Welcome {
    Welcome {
        sections: vec![Section {
            title: "fastgate 1.2.3 is installed".to_owned(),
            lines: vec!["Home: /h (created)".to_owned()],
        }],
        term: "xterm-256color".to_owned(),
        locale: "en_GB.UTF-8".to_owned(),
    }
}

fn shown(form: &Form, width: u16, height: u16) -> String {
    let plan = vec!["fastgate.yaml: show-insights: false".to_owned()];
    text(form, &plan, &Theme::exact(Scheme::Violet), width, height)
}

#[test]
fn next_and_back_walk_the_pages_in_order_and_stop_at_the_ends() {
    let mut form = form().welcoming(welcome());
    assert_eq!(form.page(), Page::Welcome);
    assert_eq!(form.step(Move::Back), Step::Stay);
    assert_eq!(form.page(), Page::Welcome, "nothing before the welcome");
    for at in 0..3 {
        form.step(Move::Next);
        assert_eq!(form.page(), Page::Choice(at));
    }
    form.step(Move::Next);
    assert_eq!(form.page(), Page::Review);
    form.step(Move::Back);
    assert_eq!(form.page(), Page::Choice(2), "back from the review");
    for _ in 0..3 {
        form.step(Move::Back);
    }
    assert_eq!(form.page(), Page::Welcome);
}

#[test]
fn without_a_welcome_the_form_opens_on_the_first_choice_and_back_stays() {
    let mut form = form();
    assert_eq!(form.page(), Page::Choice(0));
    form.step(Move::Back);
    assert_eq!(form.page(), Page::Choice(0));
}

#[test]
fn up_and_down_pick_within_the_open_choice_and_stop_at_its_ends() {
    let mut form = form();
    form.step(Move::Up);
    assert_eq!(form.choices[0].picked, 0, "nothing above the first");
    form.step(Move::Down);
    form.step(Move::Down);
    form.step(Move::Down);
    assert_eq!(form.choices[0].picked, 2, "nothing below the last");
    assert_eq!(form.scheme(), Some(Scheme::Dark), "the screen draws in it");
    assert_eq!(form.choices[1].picked, 1, "another choice stays");
}

#[test]
fn recommended_resets_the_open_choice_and_on_the_review_every_choice() {
    let mut form = form();
    form.step(Move::Down);
    form.step(Move::Next);
    form.step(Move::Recommended);
    assert_eq!(form.choices[1].picked, 0, "the open choice");
    assert_eq!(form.choices[0].picked, 1, "not the others");
    form.step(Move::Next);
    form.step(Move::Next);
    assert_eq!(form.page(), Page::Review);
    form.step(Move::Recommended);
    assert!(form.choices.iter().all(|c| c.picked == c.recommended));
}

#[test]
fn next_on_the_review_saves_and_the_last_page_closes() {
    let mut form = form();
    for _ in 0..3 {
        form.step(Move::Next);
    }
    assert_eq!(form.step(Move::Next), Step::Save);
    assert_eq!(form.page(), Page::Review, "saving is the caller's");
    form.saved(vec![Section {
        title: "Saved".to_owned(),
        lines: vec!["tui.toml: theme = \"blue\"".to_owned()],
    }]);
    assert_eq!(form.page(), Page::Done);
    assert_eq!(form.step(Move::Back), Step::Stay);
    assert_eq!(
        form.step(Move::Next),
        Step::Open,
        "Enter opens the live view"
    );
    assert_eq!(form.step(Move::Right), Step::Open);
    assert_eq!(form.step(Move::Leave), Step::Close, "Esc only finishes");
}

#[test]
fn leave_before_saving_leaves_from_every_page() {
    let mut form = form().welcoming(welcome());
    for _ in 0..5 {
        assert_eq!(form.step(Move::Leave), Step::Leave);
        form.step(Move::Next);
    }
}

#[test]
fn a_choice_whose_index_is_past_its_options_is_dropped_and_an_empty_form_takes_every_move() {
    let mut form = Form::new(vec![
        choice("bad", &["one"], 3, 0),
        choice("none", &[], 0, 0),
    ]);
    assert!(form.choices.is_empty());
    assert_eq!(form.page(), Page::Review);
    for asked in [Move::Up, Move::Down, Move::Back, Move::Recommended] {
        assert_eq!(form.step(asked), Step::Stay);
    }
    assert_eq!(form.step(Move::Next), Step::Save);
}

#[test]
fn a_theme_name_that_is_no_theme_draws_none() {
    let mut theme = choice("theme", &["pink"], 0, 0);
    theme.theme = true;
    assert_eq!(Form::new(vec![theme]).scheme(), None);
}

#[test]
fn a_choice_page_shows_one_row_for_each_option_with_its_meaning_and_the_sketch() {
    let mut form = form();
    form.step(Move::Next);
    form.step(Move::Next);
    // Too short for air between the options, so everything stands close.
    let shown = shown(&form, 100, 18);
    assert!(shown.contains(" fastgate setup"), "{shown}");
    assert!(shown.contains("Step 3 of 3"), "{shown}");
    assert!(
        shown.contains("✓ theme › ✓ insights › cpu › Review"),
        "{shown}"
    );
    assert!(
        shown.contains("  The cpu\n  Helps here. Costs that."),
        "{shown}"
    );
    assert!(
        shown.contains("  › ● 25%  recommended  Picking 25% means this.\n    ○ 50%               Picking 50% means this."),
        "aligned columns: {shown}"
    );
    assert!(
        shown.contains(
            "  On this machine\n    ▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆▆\n    ▆ 12 cores for tests    ▆ 4 kept free"
        ),
        "one lower block, told apart by colour: {shown}"
    );
    assert!(shown.contains("Enter next"), "{shown}");
    let plain = text(&form, &[], &Theme::plain(Scheme::Violet), 100, 18);
    assert!(
        plain.contains("███████████████████████████████████████████████████████████████████████░░░░░░░░░░░░░░░░░░░░░░░\n    █ 12 cores for tests    ░ 4 kept free"),
        "without colour each part has its own sign: {plain}"
    );
}

#[test]
fn a_page_with_room_gives_its_options_air_and_its_bar_two_lines() {
    let mut form = form();
    form.step(Move::Go(Page::Choice(2)));
    let tall = shown(&form, 100, 40);
    assert!(
        tall.contains("means this.\n\n    ○ 50%               Picking 50% means this.\n\n"),
        "{tall}"
    );
    let bar = |sign: &str| format!("    {}\n", sign.repeat(94));
    assert!(
        tall.contains(&format!("{}{}\n    ▆ 12 cores", bar("█"), bar("▆"))),
        "{tall}"
    );
    // A bar takes what the window leaves, up to its most.
    let cells = |width: u16| shown(&form, width, 40).matches('█').count();
    assert!(cells(80) < cells(110) && cells(110) < cells(130));
    assert_eq!(cells(130), cells(200));
}

#[test]
fn the_review_shows_every_pick_and_what_saving_writes() {
    let mut form = form();
    for _ in 0..3 {
        form.step(Move::Next);
    }
    let shown = shown(&form, 100, 30);
    assert!(
        shown.contains("The theme      violet  recommended"),
        "{shown}"
    );
    assert!(shown.contains("The insights   off\n"), "{shown}");
    assert!(
        shown.contains("  Saving writes\n    fastgate.yaml: show-insights: false"),
        "{shown}"
    );
    assert!(shown.contains("Enter save"), "{shown}");
}

#[test]
fn the_welcome_draws_the_logo_beside_the_words_where_it_fits_and_the_words_alone_where_not() {
    let form = form().welcoming(welcome());
    let wide = shown(&form, 140, 40);
    assert!(wide.contains('⣿'), "the logo: {wide}");
    assert!(wide.contains("fastgate 1.2.3 is installed"), "{wide}");
    let narrow = shown(&form, 60, 40);
    assert!(!narrow.contains('⣿'), "{narrow}");
    assert!(
        narrow.contains("  fastgate 1.2.3 is installed\n    Home: /h (created)"),
        "{narrow}"
    );
}

#[test]
fn a_short_screen_scrolls_so_the_options_show_and_a_narrow_one_puts_the_meaning_under_them() {
    let form = form();
    let short = shown(&form, 100, 8);
    assert!(short.contains("● violet"), "{short}");
    assert!(short.contains("○ dark"), "{short}");
    let narrow = shown(&form, 40, 30);
    assert!(narrow.lines().all(|l| l.chars().count() <= 40), "{narrow}");
    assert!(narrow.contains("○ dark\n"), "{narrow}");
    assert_eq!(wrap("one two three", 10), vec!["one two", "three"]);
    assert_eq!(wrap("", 10), vec![String::new()]);
    assert_eq!(
        wrap("averyveryverylongword x", 10),
        vec!["averyveryverylongword", "x"]
    );
}

#[test]
fn pick_takes_an_option_of_the_open_choice_and_go_jumps_to_any_page_but_the_last() {
    let mut form = form().welcoming(welcome());
    assert_eq!(form.step(Move::Go(Page::Choice(2))), Step::Stay);
    assert_eq!(form.page(), Page::Choice(2));
    form.step(Move::Pick(1));
    assert_eq!(form.choices[2].picked, 1);
    form.step(Move::Pick(9));
    assert_eq!(form.choices[2].picked, 1, "past the options picks nothing");
    form.step(Move::Go(Page::Done));
    assert_eq!(form.page(), Page::Choice(2), "the last page only by saving");
    form.step(Move::Go(Page::Welcome));
    assert_eq!(form.page(), Page::Welcome, "back to any page before");
    form.step(Move::Go(Page::Review));
    form.saved(Vec::new());
    form.step(Move::Go(Page::Choice(0)));
    assert_eq!(form.page(), Page::Done, "saved stays saved");
}

#[test]
fn every_move_has_a_letter_for_a_keyboard_without_arrows() {
    let none = KeyModifiers::NONE;
    for (keys, asked) in [
        ("wk", Move::Up),
        ("sj", Move::Down),
        ("ah", Move::Left),
        ("dl", Move::Right),
        ("b", Move::Back),
        ("r", Move::Recommended),
        ("q", Move::Leave),
    ] {
        for key in keys.chars() {
            assert_eq!(mapped(KeyCode::Char(key), none), Some(asked), "{key}");
        }
    }
    assert_eq!(mapped(KeyCode::Backspace, none), Some(Move::Back));
    assert_eq!(mapped(KeyCode::Enter, none), Some(Move::Next));
}

#[test]
fn a_click_on_a_step_goes_there_and_a_click_on_an_option_picks_it() {
    let mut form = form();
    form.step(Move::Next);
    let mut buffer = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 100, 30));
    let plan = Vec::new();
    let hits = draw::draw(&form, &plan, &Theme::exact(Scheme::Violet), &mut buffer);
    let at = |row: u16, column: u16| {
        let mouse = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        clicked(mouse, &hits)
    };
    let row: Vec<String> = (0..100)
        .map(|x| buffer[(x, 1)].symbol().to_owned())
        .collect();
    let review = (0..100)
        .find(|&x| row[x..].concat().starts_with("Review"))
        .expect("named") as u16;
    assert_eq!(at(1, review + 2), Some(Move::Go(Page::Review)));
    let off = (0..30)
        .find(|&y| {
            (0..100)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .contains("○ on ")
        })
        .expect("drawn");
    assert_eq!(at(off, 50), Some(Move::Pick(0)));
    assert_eq!(at(0, 0), None, "the head takes no click");
}

#[test]
fn a_shared_row_shows_where_its_option_stands_and_leaps_stop_at_its_ends() {
    let mut room = choice("room", &["off"], 0, 0);
    room.options.extend((1..=20).map(|n| Opt {
        label: format!("{n} GiB"),
        says: "By hand.".to_owned(),
        sketch: None,
        row: Some(Row {
            name: "manual".to_owned(),
            entry: n == 1,
        }),
        warns: false,
    }));
    let mut form = Form::new(vec![room]);
    form.step(Move::More);
    assert_eq!(form.choices[0].picked, 0, "no amount to leap in");
    form.step(Move::Down);
    assert!(shown(&form, 100, 30).contains("1 GiB  ●───"));
    form.step(Move::More);
    assert_eq!(form.choices[0].picked_label(), "9 GiB");
    for _ in 0..3 {
        form.step(Move::More);
    }
    assert!(shown(&form, 100, 30).contains("━━━●  20 GiB"));
    form.step(Move::Less);
    assert_eq!(form.choices[0].picked_label(), "12 GiB");
}
