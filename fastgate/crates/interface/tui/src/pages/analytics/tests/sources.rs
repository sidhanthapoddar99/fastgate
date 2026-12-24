//! Which runs the page reads, and where its rows lead.

use super::{line, on, shown};
use crate::app::Effect;
use crate::pages::Page;
use crate::testing::analyses::EXPORTS;
use crate::testing::{Stage, story};
use fastgate_status::Part;

fn did(stage: &Stage) -> String {
    format!("{:?}", stage.did)
}

#[test]
fn two_versions_are_held_against_each_other_over_every_kept_run() {
    let mut stage = on("tab w");
    let screen = shown(&mut stage);
    line(&screen, &["0.1.229"]);
    line(&screen, &["╭ Versions ─"]);
    stage.press("down enter");
    let screen = shown(&mut stage);
    assert!(screen.contains("of fastgate 0.1.229"), "{screen}");
    assert!(screen.contains("of fastgate 0.1.230"), "{screen}");
    line(&screen, &["api", "1m 56s", "2m 32s", "31% more"]);
    assert!(did(&stage).contains("\"--fastgate\", \"0.1.229\", \"0.1.230\""));
    // The days say nothing of it, so none is in view.
    assert!(screen.contains("Every kept run"), "{screen}");
}

#[test]
fn an_export_has_its_own_projects_and_leads_to_no_page_of_this_machine() {
    let mut stage = on("e down enter");
    let screen = shown(&mut stage);
    assert!(screen.contains("fastgate-export-2026-12-11"), "{screen}");
    assert!(did(&stage).contains(&format!("\"--from\", \"{}\"", EXPORTS[0])));
    // Its rows open nothing here.
    stage.did.clear();
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Analytics);
    let copied = did(&stage);
    assert!(copied.contains("fastgate analyze"), "{copied}");
    // Its projects are chosen apart from the filter of the other pages.
    stage.press("p harbor enter");
    assert!(stage.app().scope.project.is_none());
    let screen = shown(&mut stage);
    assert!(!screen.contains("● notebook"), "{screen}");
    stage.press("e home enter");
    let screen = shown(&mut stage);
    assert!(screen.contains("● notebook"), "{screen}");
}

#[test]
fn an_export_in_view_is_named_on_every_tab_of_a_small_terminal_too() {
    for tabs in 0..5 {
        let stage = on(&format!("e down enter{}", " tab".repeat(tabs)));
        let screen = stage.screen(80, 24);
        assert!(screen.contains("e [fastgate-export"), "{screen}");
    }
}

/// The page with the row marked that this list's title and this text name.
fn marked(keys: &str, what: &str) -> Stage {
    let mut stage = on(keys);
    for _ in 0..60 {
        let screen = shown(&mut stage);
        if screen.lines().any(|l| l.contains('▌') && l.contains(what)) {
            return stage;
        }
        stage.press("down");
    }
    panic!("no row says {what}: {}", shown(&mut stage));
}

#[test]
fn a_finding_opens_its_row_on_improve_and_a_target_its_row_on_speed() {
    let mut stage = marked("", "│▌memory: 21 runs");
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Improve);
    let screen = shown(&mut stage);
    line(&screen, &["▌", "memory: 21 runs waited"]);
    let mut stage = marked("", "│▌web ");
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Speed);
    line(&shown(&mut stage), &["▌", "web"]);
}

#[test]
fn a_run_opens_when_the_view_lists_it_and_else_gives_its_command() {
    let mut stage = marked("", "│▌gate --all");
    stage.did.clear();
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Analytics);
    assert!(
        did(&stage).contains("fastgate analyze run "),
        "{}",
        did(&stage)
    );
    // The same run, now among those that the view lists.
    let mut doc = story();
    let Some(Part::Read(commands)) = &mut doc.commands else {
        panic!("the story has runs");
    };
    let told = did(&stage);
    let id = told.split("analyze run ").nth(1).expect("an ID");
    let id: String = id.chars().take(12).collect();
    let run = &mut commands.runs[0];
    run.id = stage_id(&id);
    run.short_id = Some(id);
    let mut stage = Stage::new(doc);
    stage.styled(190, 60);
    stage.press(super::OPEN);
    while !shown(&mut stage).contains("│▌gate --all") {
        stage.press("down");
    }
    stage.press("enter");
    assert!(!stage.did.iter().any(|e| matches!(e, Effect::Copy(_))));
}

/// The whole ID of the example's run with this short one.
fn stage_id(short: &str) -> String {
    use crate::analysis::{Answer, Ask, Says};
    let words = vec!["--since".into(), "7d".into()];
    let answer = crate::testing::analyses::Runs::default().answer(&Ask::Analyze(words));
    let Ok(Answer::Analyzed(analyzed)) = answer else {
        panic!("the example answers");
    };
    let Says::Summary { summary, .. } = analyzed.says else {
        panic!("a summary");
    };
    let run = summary.longest.into_iter();
    let mut run = run.filter(|run| run.short_id.as_deref() == Some(short));
    run.next().expect("the run").run_id
}
