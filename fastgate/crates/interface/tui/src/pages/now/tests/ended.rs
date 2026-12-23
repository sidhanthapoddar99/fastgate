//! The runs that ended last, which are rows, and where Enter leads from each row.

use super::{idle, line, with};
use crate::app::opened::What;
use crate::pages::{Enter, Page, now};
use crate::testing::{Stage, fresh, story};
use fastgate_status::{Part, Status};

/// The story with other runs kept.
fn kept(change: impl Fn(&mut Vec<fastgate_status::CommandRun>)) -> Status {
    let mut doc = story();
    if let Some(Part::Read(c)) = &mut doc.commands {
        change(&mut c.runs);
    }
    doc
}

fn opened(stage: &mut Stage) -> &str {
    match &stage.app().mode.opened().expect("an opened run").what {
        What::Run(run) => &run.id,
        What::Cause(_) => panic!("a cause and no run"),
    }
}

#[test]
fn a_finished_run_is_a_row_that_enter_opens() {
    for (width, height) in [(80, 24), (120, 40)] {
        let mut stage = Stage::new(story());
        stage.styled(width, height);
        // From the first in line: the other one that waits, the newest run, the one before it.
        stage.press("down down down");
        let screen = stage.screen(width, height);
        let marked = line(&screen, "▌✗");
        assert!(
            marked.contains("web") && marked.contains("14:24"),
            "{screen}"
        );
        assert!(screen.contains("Enter open "), "{screen}");
        let told = stage.screens(width, height);
        for said in ["timed out after 30s", "tests/sidebar.spec.ts:31"] {
            assert!(told.contains(said), "{told}");
        }
        stage.press("enter");
        assert_eq!(opened(&mut stage), "1a24177b0c5-42d1e");
    }
}

#[test]
fn a_run_that_the_queue_still_has_is_listed_once() {
    let doc = kept(|runs| runs[0].id = "1a2417b4c11-43a02".into());
    let screen = Stage::new(doc).screen(120, 40);
    assert!(!screen.contains("14:29"), "{screen}");
}

/// Where Enter leads from the row that runs under this label.
fn from(label: &str, doc: Status) -> (Stage, String) {
    let mut doc = doc;
    if let Part::Read(q) = &mut doc.queue {
        q.running.truncate(1);
        q.waiting.clear();
        q.running[0].target = label.into();
    }
    let mut stage = Stage::new(doc);
    stage.styled(120, 40);
    stage.press("enter");
    let screen = stage.screen(120, 40);
    (stage, screen)
}

#[test]
fn enter_never_leads_to_an_empty_page() {
    for label in [
        "several targets",
        "outputs of a run",
        "long",
        "web · reused",
        "api",
        "gate",
    ] {
        let (mut stage, screen) = from(label, story());
        assert_eq!(stage.app().page, Page::Runs, "{label}");
        assert!(
            !screen.contains("Nothing here matches"),
            "{label}\n{screen}"
        );
        assert!(
            screen.contains("only harbor") && screen.contains("slot-"),
            "{label}\n{screen}"
        );
    }
}

#[test]
fn a_target_that_never_finished_is_said_to_have_no_run() {
    let (_, screen) = from("long", story());
    let said = "No finished run of long is listed. These are the other runs of harbor.";
    assert!(screen.contains(said), "{screen}");
    let (mut stage, screen) = from("several targets", story());
    assert!(
        !screen.contains("No finished run"),
        "it is no target\n{screen}"
    );
    assert_eq!(stage.app().state().find, "");
    let (mut stage, _) = from("web · prepare", story());
    assert_eq!(stage.app().state().find, "web");
}

#[test]
fn enter_follows_the_selection_and_the_history_in_the_next_document() {
    let mut doc = with(|q| {
        q.running.truncate(1);
        q.waiting.clear();
        q.running[0].target = "api".into();
    });
    let mut stage = Stage::new(doc.clone());
    let first = stage.app().enter();
    assert!(matches!(&first, Enter::Go { find, .. } if find == "api"));
    stage.wait(1_000);
    assert_eq!(stage.app().enter(), first);
    stage.press("down");
    assert!(matches!(stage.app().enter(), Enter::Run(_)));
    stage.press("up");
    assert_eq!(stage.app().enter(), first);
    if let Some(Part::Read(commands)) = &mut doc.commands {
        commands.runs.clear();
    }
    stage.document(doc);
    assert_eq!(stage.app().enter(), Enter::Nothing);
}

#[test]
fn the_word_of_enter_fits_where_it_leads() {
    let word = |label: &str, doc: Status| {
        let mut doc = doc;
        if let Part::Read(q) = &mut doc.queue {
            q.running[2].target = label.into();
            q.running[2].project = "harbor-3c1d2e4f5a6b".into();
        }
        let mut stage = Stage::new(doc);
        stage.styled(120, 40);
        stage.press("up up up up");
        let screen = stage.screen(120, 40);
        screen.lines().last().unwrap_or_default().to_owned()
    };
    let own = word("api", story());
    assert!(own.contains("Enter its runs  "), "{own}");
    let all = word("several targets", story());
    assert!(all.contains("Enter runs of harbor  "), "{all}");
    // No run of it is kept, so there is nowhere to go.
    let none = word("api", kept(Vec::clear));
    assert!(!none.contains("Enter"), "{none}");
}

#[test]
fn a_finished_run_is_copied_with_its_folder_while_that_is_there() {
    let sent = |doc: Status| {
        let mut stage = Stage::new(doc);
        stage.styled(120, 40);
        stage.press("end c");
        (format!("{:?}", stage.did), stage.screen(120, 40))
    };
    let (did, _) = sent(story());
    assert!(
        did.contains("harbor/.worktrees/slot-2 && fastgate run api"),
        "{did}"
    );
    let gone = kept(|runs| runs.iter_mut().for_each(|r| r.worktree_gone = true));
    let (did, screen) = sent(gone);
    assert!(did.contains("\"fastgate run api"), "{did}");
    assert!(screen.contains("is gone"), "{screen}");
}

#[test]
fn sorted_by_the_time_the_newest_stays_first() {
    let mut stage = Stage::new(idle());
    stage.styled(120, 40);
    stage.press("s s s");
    assert!(line(&stage.screen(120, 40), "▌✓").contains("14:29"));
}

#[test]
fn the_only_checkout_of_a_project_is_left_out_of_the_name() {
    let doc = kept(|runs| {
        runs[0].worktree = "/home/dev/projects/notes".into();
        runs[0].project = "notes-0a1b2c3d4e5f".into();
    });
    // Wide enough for the worktree's column beside the detail.
    let mut stage = Stage::new(doc);
    stage.styled(160, 48);
    stage.press("down down");
    let screen = stage.screen(160, 48);
    assert!(!stage.screens(160, 48).contains("── Why"), "it passed");
    assert!(screen.contains("│ Project      notes"), "{screen}");
    assert!(
        line(&screen, "│ Folder ").contains("~/projects/notes"),
        "{screen}"
    );
    let row = line(&screen, "▌✓");
    assert!(row.contains("● notes") && row.contains("gate"), "{screen}");
    assert!(row.contains(" main "), "{screen}");
}

#[test]
fn a_new_machine_says_how_to_begin() {
    let mut stage = Stage::new(fresh());
    let screen = stage.screen(120, 40);
    assert!(screen.contains("Start one with  fastgate run"), "{screen}");
    stage.press("enter");
    assert_eq!(stage.app().page, Page::Now);
    let cx = stage.app().cx().expect("a document");
    assert_eq!(now::model(&cx).0.items.len(), 0);
}

#[test]
fn the_mark_stays_on_a_run_that_ends() {
    let mut stage = Stage::new(story());
    stage.styled(120, 40);
    stage.press("up");
    let Part::Read(q) = &story().queue else {
        panic!("the story has its queue");
    };
    let doc = stage.screen(120, 40);
    let marked = line(&doc, "▌⠦");
    let run = q.running.iter().find(|r| marked.contains(&r.target));
    let run = run.expect("the marked run").run.clone();
    let mut doc = with(|q| q.running.retain(|r| r.run != run));
    if let Some(Part::Read(c)) = &mut doc.commands {
        c.runs[0].id = run;
    }
    stage.document(doc);
    let screen = stage.screen(120, 40);
    assert!(line(&screen, "▌✓").contains("14:29"), "{screen}");
    assert!(screen.contains("Enter open "), "{screen}");
}

#[test]
fn one_esc_comes_back_to_the_same_row() {
    for label in ["several targets", "long", "api"] {
        let (mut stage, _) = from(label, story());
        assert_eq!(stage.app().page, Page::Runs, "{label}");
        stage.press("esc");
        let screen = stage.screen(120, 40);
        // A target column too narrow for `several targets` has the page's short word for it.
        let shown = if label == "several targets" {
            "several"
        } else {
            label
        };
        assert!(line(&screen, "▌⠦").contains(shown), "{screen}");
        assert!(screen.contains("all projects"), "{screen}");
    }
}

#[test]
fn a_target_keeps_the_letters_of_its_name() {
    let mut doc = idle();
    if let Some(Part::Read(c)) = &mut doc.commands {
        let run = &mut c.runs[1];
        // The whole target failed, and no test of it.
        run.targets.clear();
        run.failures.truncate(1);
        (run.failures[0].target, run.failures[0].case_id) = ("broken".into(), None);
    }
    let mut stage = Stage::new(doc);
    stage.styled(120, 40);
    stage.press("down");
    let screen = stage.screens(120, 40);
    assert!(screen.contains("✗ broken failed"), "{screen}");
}

#[test]
fn the_details_name_the_run_where_it_ran_and_how_long_a_failure_took() {
    let mut stage = Stage::new(story());
    stage.screen(120, 40);
    // The list leads with the first in line; the last running run stands above it.
    stage.press("up");
    let running = stage.screen(120, 40);
    for said in [
        "╭ Details",
        "Project      fastgate",
        "~/projects/fastgate/",
        "Started",
        "this machine, dev-desktop",
        "Ubuntu 24.04.1 LTS",
        "Cores",
        "Share",
    ] {
        assert!(running.contains(said), "{said}\n{running}");
    }
    // The first run that failed says why under all else and still how long it took.
    let mut failed = stage.screen(120, 40);
    for _ in 0..12 {
        if failed.lines().any(|l| l.contains("│▌✗")) {
            break;
        }
        stage.press("down");
        failed = stage.screen(120, 40);
    }
    assert!(line(&failed, "╭ Details").ends_with("─╮"), "{failed}");
    let told = stage.screens(120, 40);
    assert!(told.contains("── Why it failed ─"), "{told}");
    // The list's row alone, without the detail beside it: its time stands before its hour.
    let pieces = line(&failed, "│▌✗").split("│ │");
    let row = pieces
        .into_iter()
        .find(|p| p.contains("▌✗"))
        .unwrap_or_default();
    let took = row
        .split_whitespace()
        .rev()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    assert!(line(&failed, "It took").contains(&took), "{took}\n{failed}");
    assert!(failed.contains("this machine, dev-desktop"), "{failed}");
}
