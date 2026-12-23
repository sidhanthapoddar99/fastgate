//! The page as a person meets it.

mod ended;
mod gaps;
mod waits;

use crate::testing::{Stage, blank, committed, fits, fresh, story};
use fastgate_status::{Part, QueueView, Status};

/// The story with another queue.
fn with(change: impl Fn(&mut QueueView)) -> Status {
    let mut doc = story();
    if let Part::Read(q) = &mut doc.queue {
        change(q);
    }
    doc
}

/// The story with nothing that runs or waits.
fn idle() -> Status {
    with(|q| {
        q.running.clear();
        q.waiting.clear();
    })
}

/// The first line of the screen that holds the text.
fn line<'a>(screen: &'a str, text: &str) -> &'a str {
    let found = screen.lines().find(|l| l.contains(text));
    found.unwrap_or_else(|| panic!("no {text:?} in\n{screen}"))
}

/// The words of a named line of a detail with the lines they wrap onto, which stand under the
/// name's column with nothing in it.
pub(super) fn told(screen: &str, name: &str) -> String {
    let lines: Vec<Vec<char>> = screen.lines().map(|l| l.chars().collect()).collect();
    let found = lines.iter().enumerate().find_map(|(row, l)| {
        let text: String = l.iter().collect();
        let mut cols = text
            .match_indices(name)
            .map(|(at, _)| text[..at].chars().count());
        // The side menu says the machine's memory by the same name, in its first cells.
        cols.find(|col| *col > 3).map(|col| (row, col))
    });
    let (row, col) = found.unwrap_or_else(|| panic!("no {name:?} in\n{screen}"));
    let part = |l: &Vec<char>| -> String {
        l.iter()
            .skip(col)
            .take_while(|c| !"│▐".contains(**c))
            .collect()
    };
    let mut said = part(&lines[row]).trim_end().to_owned();
    for l in &lines[row + 1..] {
        let next = part(l);
        let under = next.chars().take(NAME).all(|c| c == ' ');
        if !under || next.trim().is_empty() {
            break;
        }
        said.push(' ');
        said.push_str(next.trim());
    }
    said
}

/// The cells of the names of a detail's lines.
const NAME: usize = 13;

#[test]
fn every_screen_is_as_committed() {
    let at = |name: &str, doc, keys: &str, w, h| {
        let mut stage = Stage::new(doc);
        stage.styled(w, h);
        stage.press(keys);
        (format!("{name}, {w} by {h}"), stage.screen(w, h))
    };
    committed(
        "now",
        &[
            at("Two wait", story(), "", 80, 24),
            at("Two wait", story(), "", 120, 40),
            at("Two wait", story(), "", 160, 48),
            at("A late run is selected", story(), "up up up", 120, 40),
            at("A finished run is selected", story(), "end", 80, 24),
            at("Nothing runs", idle(), "down", 120, 40),
            at("No usual time", waits::untimed(), "", 120, 40),
            at("Nothing could be read", blank(), "", 80, 24),
            at("A new machine", fresh(), "", 80, 24),
        ],
    );
}

#[test]
fn many_runs_with_long_times_fit_at_every_size() {
    let crowd = with(|q| {
        for n in 0..30 {
            let mut run = q.running[n % 3].clone();
            run.run = format!("more-{n}");
            run.running_ms += 4_000_000 * n as u64;
            run.usual_ms = (n % 4 > 0).then_some(n as u64 * 3_000_000);
            run.holder_alive = n % 5 > 0;
            run.threads = 100 + n as u32;
            q.waiting[0].holding.push(run.run.clone());
            q.running.push(run);
        }
    });
    fits(&crowd, "1");
}

#[test]
fn a_run_with_no_usual_time_has_no_bar_and_says_so() {
    let doc = with(|q| q.running.iter_mut().for_each(|r| r.usual_ms = None));
    for (width, said) in [(80, "1m 52s, no usual time"), (120, "no usual time yet")] {
        let screen = Stage::new(doc.clone()).screen(width, 25);
        let row = line(&screen, "api");
        assert!(row.contains(said), "{screen}");
        assert!(!row.contains('█') && !row.contains('─'), "{screen}");
    }
}

#[test]
fn a_slot_number_is_never_cut() {
    let tree = "/home/dev/projects/harbor/.worktrees/slot-12";
    let doc = with(|q| q.running[0].worktree = tree.into());
    let screen = Stage::new(doc).screen(80, 24);
    assert!(line(&screen, "api").contains("slot-12"), "{screen}");
}

#[test]
fn another_reason_stands_in_the_queues_words_with_runs_by_name() {
    let doc = with(|q| {
        let first = &mut q.waiting[0];
        first.kind = Some("behind-starved".into());
        first.why = format!("run {} is reserving room", q.running[0].run);
        first.estimate_ms = None;
    });
    let screen = Stage::new(doc).screen(180, 48);
    let row = line(&screen, "web  ");
    assert!(
        row.contains("harbor · api in slot-3 is reserving room"),
        "{screen}"
    );
    assert!(row.contains("unknown"), "{screen}");
    let starts = line(&screen, "Starts  ");
    assert!(
        starts.contains("nobody knows: the queue cannot time this"),
        "{screen}"
    );
}

#[test]
fn what_stops_every_start_stands_over_the_rest() {
    let doc = with(|q| {
        let why = "available memory is 3.0 GiB, below the reserve of 16.0 GiB";
        q.memory_start_block = Some(why.into());
    });
    for width in [80, 120] {
        let screen = Stage::new(doc.clone()).screen(width, 24);
        // The detail's first line, after who started it where the box's edge has no room for that.
        let rows: Vec<&str> = screen.lines().collect();
        // The box's edge and its first line say its place in line, then who started it.
        let title = rows.iter().position(|l| l.contains("first in line"));
        let mut next = title.expect("a title") + 1;
        while rows[next].contains("first in line") || rows[next].contains("started by") {
            next += 1;
        }
        assert!(rows[next].contains("! No"), "{screen}");
        // The whole reason, over as many lines as it takes.
        let detail = |l: &str| l.rsplit('│').nth(1).unwrap_or_default().trim().to_owned();
        let said = format!("{} {}", detail(rows[next]), detail(rows[next + 1]));
        assert!(said.contains("available memory is 3.0 GiB"), "{said}");
        assert!(said.contains("below the reserve of 16.0 GiB"), "{said}");
        let tile = line(&screen, "! 1 over");
        assert!(
            ["! nothing can start", "! none can start", "! no starts"]
                .iter()
                .any(|w| tile.contains(w)),
            "the key number says it too\n{screen}"
        );
    }
}

#[test]
fn a_run_whose_command_is_gone_is_called_stuck() {
    let doc = with(|q| q.running[1].holder_alive = false);
    let mut stage = Stage::new(doc);
    stage.styled(120, 40);
    stage.press("up");
    let screen = stage.screen(120, 40);
    assert!(
        line(&screen, "! stuck  ●").contains("gate      slot-4"),
        "{screen}"
    );
    assert!(screen.contains("! 1 stuck"), "{screen}");
    assert!(
        screen.contains("! The command that started it is gone"),
        "{screen}"
    );
}

#[test]
fn a_claim_is_no_run() {
    let doc = with(|q| {
        let mut claim = q.running[0].clone();
        claim.run = "a-claim".into();
        claim.claim = true;
        q.running.push(claim);
    });
    let screen = Stage::new(doc).screen(120, 40);
    assert_eq!(screen, Stage::new(story()).screen(120, 40));
}

#[test]
fn entries_that_cannot_be_read_are_said_and_explained() {
    let doc = with(|q| {
        q.damaged.push(fastgate_status::Damaged {
            run: "1a2417b0000-00000".into(),
            lease: true,
            why: "the file ends too early".into(),
        });
    });
    let mut stage = Stage::new(doc);
    let screen = stage.screen(120, 40);
    assert!(screen.contains("! 1 cannot be read"), "{screen}");
    stage.press("?");
    assert!(stage.screen(120, 40).contains("the file ends too early"));
}

#[test]
fn the_mark_follows_a_run_that_starts() {
    let mut stage = Stage::new(story());
    stage.styled(120, 40);
    stage.press("down");
    stage.document(with(|q| {
        let waiting = q.waiting.remove(1);
        let mut run = q.running[0].clone();
        (run.run, run.project) = (waiting.run, waiting.project);
        (run.target, run.worktree) = (waiting.target, waiting.worktree);
        q.running.push(run);
    }));
    let screen = stage.screen(120, 40);
    let marked = line(&screen, "▌⠦");
    assert!(marked.contains("● fastgate   fastgate  slot-1"), "{screen}");
}

#[test]
fn copy_never_ends_a_run() {
    let mut stage = Stage::new(story());
    stage.press("c");
    assert!(
        stage
            .screen(120, 40)
            .contains("fastgate queue why 1a2417b5d8d-43a99")
    );
    stage.press("up c");
    let sent = format!("{:?}", stage.did);
    assert!(sent.contains("\"fastgate queue\""), "{sent}");
    assert!(!sent.contains("cancel"), "{sent}");
}

#[test]
fn the_project_filter_hides_the_others_and_says_so() {
    let mut stage = Stage::new(story());
    stage.styled(120, 40);
    stage.press("p lumen enter");
    let screen = stage.screen(120, 40);
    assert!(screen.contains("Nothing of lumen is running."), "{screen}");
    assert!(!screen.contains("harbor"), "{screen}");
}

#[test]
fn here_finds_the_runs_of_this_folder_and_not_of_the_one_around_it() {
    let mut doc = with(|q| {
        // The main checkout holds the slot that the view stands in.
        q.running[0].worktree = "/home/dev/projects/fastgate".into();
        q.running[1].worktree = "/home/dev/projects/fastgate/.worktrees/slot-3".into();
    });
    doc.folder = "/home/dev/projects/fastgate/.worktrees/slot-3/crates".into();
    let mut stage = Stage::new(doc);
    stage.styled(120, 40);
    stage.press("/ here enter");
    let screen = stage.screen(120, 40);
    assert!(screen.contains("find: here   1 of 15 match"), "{screen}");
    assert!(line(&screen, "⠦").contains("slot-3"), "{screen}");
}
