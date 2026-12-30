use crate::analysis::{Answer, Ask, Says};
use crate::app::mode::{Mode, SettingPage};
use crate::app::{Effect, Msg};
use crate::model::look::Days;
use crate::testing::{NOW, Stage, committed, fits, story};
use crate::theme::{Scheme, Theme};
use std::path::Path;

const OPEN: &str = "@Code_quality >fastgate";
const COMMAND: &str = "fastgate analyze code --since 30d --json";

fn on(keys: &str) -> Stage {
    let mut stage = Stage::new(story());
    stage.press(OPEN);
    stage.press(keys);
    stage
}

fn requests(stage: &Stage) -> Vec<&Ask> {
    stage
        .did
        .iter()
        .filter_map(|effect| match effect {
            Effect::Analyse(ask @ Ask::Code { .. }) => Some(ask),
            _ => None,
        })
        .collect()
}

fn copies(stage: &Stage) -> Vec<&str> {
    stage
        .did
        .iter()
        .filter_map(|effect| match effect {
            Effect::Copy(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_screens_are_as_committed() {
    let mut screens = Vec::new();
    for (name, keys) in [
        ("hard places", ""),
        ("one file", "enter"),
        ("together", "v"),
        ("one pair", "v enter"),
    ] {
        for (width, height) in [(120, 40), (80, 24)] {
            let text = on(keys).screen(width, height);
            screens.push((format!("{name} {width}x{height}"), text));
        }
    }
    committed("quality", &screens);
}

#[test]
fn both_tabs_fit_with_and_without_colour() {
    fits(&story(), OPEN);
    fits(&story(), &format!("{OPEN} v"));
}

#[test]
fn the_ranking_keeps_ten_file_names_and_the_commands_numbers() {
    let stage = on("");
    for (w, h) in [(120, 40), (80, 24)] {
        let screen = stage.screen(w, h);
        for text in [
            "[Hard places]",
            "[30 days]",
            "33,460 lines",
            "+537",
            "9,152 lines",
            "-47",
            "Ten files hold 10.0% of the code and took 99.8% of its changes.",
            "task_8.rs",
        ] {
            assert!(screen.contains(text), "{text}\n{screen}");
        }
        assert!(!screen.contains("task_9.rs"), "{screen}");
        let row = |name: &str| screen.lines().find(|l| l.contains(name)).expect("a file");
        let top = row("next_job.rs");
        assert!(top.contains('…'), "{top}");
        for text in ["1,309", "247×", "+1,298", "41s"] {
            assert!(top.contains(text), "{text}\n{top}");
        }
        assert!(row("request.rs").contains("unknown"), "{screen}");
    }
}

#[test]
fn enter_shows_signed_weeks_and_the_other_file_from_either_end_of_the_pair() {
    let mut stage = on("enter");
    let screen = stage.screen(80, 24);
    assert!(matches!(
        stage.app().mode,
        Mode::Setting(SettingPage::Words)
    ));
    assert!(screen.contains("Growth by week"), "{screen}");
    assert!(
        screen.lines().any(|l| l.contains("━") && l.contains("-24")),
        "{screen}"
    );
    assert!(screen.contains("client/src/request.rs"), "{screen}");
    stage.press("end");
    assert!(stage.screen(80, 24).contains(COMMAND));
    stage.press("esc down enter end");
    assert!(stage.screen(80, 24).contains("next_job.rs"));
    stage.press("esc v");
    let screen = stage.screen(80, 24);
    let pair = screen
        .lines()
        .find(|l| l.contains("21 of 25 times"))
        .expect("a pair");
    assert!(
        pair.contains("next_job.rs") && pair.contains("request.rs"),
        "{pair}"
    );
    stage.press("enter");
    let screen = stage.screen(80, 24);
    assert!(screen.contains("One job may be spread over"), "{screen}");
    stage.press("c");
    assert_eq!(copies(&stage), [COMMAND]);
    assert_eq!(requests(&stage).len(), 1, "both tabs use one answer");
}

#[test]
fn a_long_history_scrolls_to_its_last_week_and_the_command() {
    let mut stage = on("t enter");
    let screen = stage.screen(80, 24);
    assert!(screen.contains("↑↓ scroll"), "{screen}");
    assert!(!screen.contains("Changed with it"));
    stage.press("end");
    let screen = stage.screen(80, 24);
    assert!(screen.contains("+500"), "{screen}");
    assert!(
        screen.contains("fastgate analyze code --since 365d --json"),
        "{screen}"
    );
}

#[test]
fn a_change_of_checkout_or_days_asks_with_the_new_command_and_copies_it() {
    let mut stage = on("c esc >harbor c");
    let asks = requests(&stage);
    let [
        Ask::Code {
            folder: here,
            words,
        },
        Ask::Code {
            folder,
            words: other,
        },
    ] = asks[..]
    else {
        panic!("{asks:?}");
    };
    assert_eq!(here, &story().folder);
    assert_eq!(words.join(" "), "code --since 30d");
    assert_eq!(words, other);
    assert_eq!(folder, Path::new("/home/dev/projects/harbor"));
    assert_eq!(
        copies(&stage),
        [
            COMMAND,
            "fastgate analyze code --since 30d --dir /home/dev/projects/harbor --json",
        ]
    );
    stage.press("t t t c");
    assert_eq!(stage.app().scope.code_days, Days::Week);
    assert_eq!(stage.app().scope.look.days, Days::Week);
    assert!(copies(&stage).last().unwrap().contains("--since 7d"));
    assert!(requests(&stage).iter().any(|ask| {
        matches!(ask, Ask::Code { words, .. } if words.last().unwrap() == "2026-12-12")
    }));
}

#[test]
fn all_projects_and_an_export_never_read_git_in_the_current_folder() {
    for source in ["projects=all", "export=a.zip"] {
        let mut stage = Stage::reading();
        stage.send(Msg::CameBack(format!(
            "page=Code quality\n{source}\nin=page\n"
        )));
        stage.document(story());
        let screen = stage.screen(80, 24);
        assert!(screen.contains("needs one project's folder"), "{screen}");
        assert!(requests(&stage).is_empty());
        stage.press("esc >harbor");
        assert_eq!(requests(&stage).len(), 1);
    }
}

#[test]
fn the_page_opens_while_git_reads_and_keeps_the_previous_answer_on_refresh() {
    let mut stage = Stage::new(story());
    stage.slow_analysis = true;
    stage.press(OPEN);
    assert!(stage.screen(80, 24).contains("Reading the files"));
    stage.answer_analysis();
    stage.press("r");
    let screen = stage.screen(120, 40);
    assert!(
        screen.contains("reading Git") && screen.contains("next_job.rs"),
        "{screen}"
    );
    stage.answer_analysis();
    assert!(!stage.screen(120, 40).contains("reading Git"));
}

#[test]
fn a_git_error_is_distinct_from_an_empty_period() {
    let mut stage = Stage::new(story());
    stage.analyses.broken = Some("This folder has no Git repository.");
    stage.press(OPEN);
    let screen = stage.screen(80, 24);
    assert!(screen.contains("no Git repository"), "{screen}");
    assert!(!screen.contains("0 commits"));
    stage.analyses.broken = None;
    stage.analyses.none = true;
    stage.press("r");
    let screen = stage.screen(80, 24);
    assert!(screen.contains("Fewer than 10 commits"), "{screen}");
    assert!(screen.contains("No readable code file changed"), "{screen}");
    stage.press("v c");
    assert_eq!(copies(&stage), [COMMAND]);
    assert!(stage.screen(80, 24).contains("No files in different parts"));
}

#[test]
fn a_short_history_and_unread_files_are_named_and_missing_numbers_are_dim() {
    let theme = Theme::exact(Scheme::Violet);
    let mut stage = Stage::new(story()).theme(theme);
    stage.slow_analysis = true;
    stage.press(OPEN);
    let ask = requests(&stage)[0].clone();
    let mut answer = stage.analyses.answer(&ask).unwrap();
    let Answer::Analyzed(ref mut analyzed) = answer else {
        panic!()
    };
    let Says::Code { code, .. } = &mut analyzed.says else {
        panic!()
    };
    code.history_since_ms = Some(NOW - 86_400_000);
    code.unread = vec!["client/src/request.rs".into(), "engine/gone.rs".into()];
    code.places[1].weeks.clear();
    stage.send(Msg::Analysed {
        ask,
        read: Ok(answer),
    });
    let screen = stage.screen(80, 24);
    assert!(
        screen.contains("Shallow clone. History starts 11 Dec."),
        "{screen}"
    );
    assert!(screen.contains("Could not read client/src/request.rs and 1 more"));
    let y = screen
        .lines()
        .position(|line| line.contains("255×"))
        .unwrap();
    let row = screen.lines().nth(y).unwrap();
    let buffer = stage.styled(80, 24);
    assert_eq!(row.matches("unknown").count(), 2, "{row}");
    for (at, _) in row.match_indices("unknown") {
        let x = crate::fmt::cells(&row[..at]) as u16;
        assert_eq!(buffer[(x, y as u16)].style().fg, Some(theme.dim()));
    }
    stage.press("down enter");
    let screen = stage.screen(80, 24);
    assert!(screen.contains("Git could not count"), "{screen}");
    assert!(!screen.contains("Growth by week"));
    stage.press("esc ?");
    assert!(stage.screen(120, 40).contains("engine/gone.rs"));
}
