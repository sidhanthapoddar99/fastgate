//! Waits on the opened run: in line, and of one target for a build that it shares.

use super::stopped::with_three_before;
use super::{SIZES, commands, friday, opened, says};
use fastgate_status::{CommandParts, CommandRun, Part, Status, TargetPhases};
use ratatui::crossterm::event::MouseEventKind;

/// A run that stood in line this long and then worked this long.
fn took(run: &mut CommandRun, waited_ms: u64, worked_ms: u64) {
    run.whole_ms = waited_ms + worked_ms;
    run.parts = Part::Read(CommandParts {
        waited_ms,
        ready_ms: 0,
        built_ms: 0,
        tested_ms: worked_ms,
        finished_ms: 0,
    });
    run.targets.truncate(1);
    let target = &mut run.targets[0];
    (target.start_ms, target.end_ms) = (Some(waited_ms), Some(waited_ms + worked_ms));
    target.wall_ms = worked_ms;
    target.status = "passed".into();
}

/// The newest run waited and worked like this. The three before it worked 25 seconds each, and
/// two of them stood in line too.
pub(crate) fn after_25s_each(waited_ms: u64, worked_ms: u64) -> Status {
    let mut doc = with_three_before(|_| {});
    let runs = &mut commands(&mut doc).runs;
    for (run, waited) in runs.iter_mut().zip([waited_ms, 25_000, 0, 16_000]) {
        took(run, waited, 25_000);
    }
    took(&mut runs[0], waited_ms, worked_ms);
    doc
}

#[test]
fn the_usual_end_on_the_time_line_comes_after_the_wait() {
    for size in SIZES {
        let screen = opened(after_25s_each(25_000, 50_000), size, None);
        let screen = screen.screen(size.0, size.1);
        // The scale stands on the first line inside the time line's box.
        let lines: Vec<&str> = screen.lines().collect();
        let edge = lines.iter().position(|l| l.contains("╭ [Time line] "));
        // Only the smallest window leaves the time line out, for what failed and the log.
        let Some(edge) = edge.filter(|_| size != (80, 20)) else {
            assert!(edge.is_none() && size == (80, 20), "{size:?}\n{screen}");
            continue;
        };
        let head: Vec<char> = lines[edge + 1].chars().collect();
        let at = |of: &str| {
            let of: Vec<char> = of.chars().collect();
            let found = head.windows(of.len()).position(|part| part == of);
            found.unwrap_or_else(|| panic!("no {of:?}\n{screen}"))
        };
        let (from, to) = (at(" 0s") + 1, at("1m 15s") + 6);
        // 25 seconds in line and 25 of work are two thirds of 75.
        let wanted = from + (to - from) * 2 / 3;
        assert!(at("▾").abs_diff(wanted) <= 1, "{wanted}\n{screen}");
    }
}

/// Two targets of one build. The first built for both, so the second was at work from 177 ms on
/// and had its first own stage at 1,293 ms.
fn one_build_for_two() -> Status {
    friday(|run| {
        run.result = "passed".into();
        run.failures.clear();
        run.whole_ms = 1_708;
        run.targets.truncate(2);
        let times = [
            ("a", (227, 1_452, 1_286), Some(1_039), 923),
            ("b", (1_293, 1_620, 1_443), None, 1_082),
        ];
        for (target, (name, (start, end, wall), build_ms, test_ms)) in
            run.targets.iter_mut().zip(times)
        {
            (target.kind, target.target) = ("test".into(), name.into());
            target.status = "passed".into();
            (target.start_ms, target.end_ms) = (Some(start), Some(end));
            target.wall_ms = wall;
            target.phases = Part::Read(TargetPhases {
                build_ms,
                test_ms: Some(test_ms),
                lock_wait_ms: Some(0),
            });
        }
    })
}

#[test]
fn a_bar_is_as_long_as_its_time_when_the_target_waited_for_a_shared_build() {
    for size in SIZES {
        let mut stage = opened(one_build_for_two(), size, None);
        stage.press("tab");
        let screen = stage.screen(size.0, size.1);
        let width = |line: &str| line.matches(['·', '░', '▓', '█']).count();
        let row = |name: &str| {
            let start = |l: &&str| l.trim_start_matches([' ', '▌']).starts_with(name);
            let rows = screen.lines().filter_map(super::inside);
            rows.into_iter().find(start).expect("its row").to_owned()
        };
        let (a, b) = (row("a  "), row("b  "));
        assert!(a.contains("1.2s") && b.contains("1.4s"), "{screen}");
        assert!(width(&b) > width(&a), "{screen}");
        // It waited 1,116 of its 1,443 ms.
        let waited = b.matches('·').count() as f64 / width(&b) as f64;
        assert!((0.7..0.85).contains(&waited), "{waited}\n{screen}");
        assert!(!a.contains('·'), "{screen}");
        // Its row in the table says it, and without a table the mouse over its bar.
        let place = super::row_of(&screen, "b ");
        stage.mouse(MouseEventKind::Moved, place);
        let over = stage.screen(size.0, size.1);
        let told = match screen.contains("Targets  ") {
            true => " 1.1s ",
            false => "1.1s for a build it shares",
        };
        says(&over, &[told]);
    }
}
