//! The looks, on the writer's clock, at what of a run goes on far longer than it usually does.

use super::super::{Line, Mode, agent, log};
use super::Progress;
use fastgate_base::progress::Late;
use std::time::{Duration, Instant};

/// Looks once a second whether a test, or a whole target, has gone on far over its usual time. The
/// log, and an agent, hear of a target once when that begins, and once more when one of its tests
/// is found to explain it. The queue's readers see every change.
pub(super) fn look(p: &mut Progress, mode: Mode, started: Instant, now: Instant) -> Vec<Line> {
    const LOOK: Duration = Duration::from_secs(1);
    let looked = p.looked.map(|at| now.saturating_duration_since(at));
    let Some(model) = p.model.as_ref() else {
        return Vec::new();
    };
    if looked.is_some_and(|since| since < LOOK) {
        return Vec::new();
    }
    p.looked = Some(now);
    let late = model.late(now);
    if late == p.late {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let snap = model.snapshot(now);
    let by_test = |late: &[Late]| late.iter().any(|late| late.test.is_some());
    let told = |(name, late): &&(String, Vec<Late>)| {
        let mut before = p.late.iter();
        before.any(|(told, before)| told == name && by_test(before) == by_test(late))
    };
    for (name, late) in late.iter().filter(|late| !told(late)) {
        let Some(text) = agent::late(late.iter().map(|late| (name.as_str(), late)), &snap) else {
            continue;
        };
        lines.push(Line::Log(log::stamped(
            now.saturating_duration_since(started),
            &text,
        )));
        if mode == Mode::Agent {
            lines.push(Line::Out(format!("fastgate {}: {text}", p.command)));
            p.printed = Some(now);
        }
        p.late_said.push(text);
    }
    p.late = late;
    if p.shares {
        lines.push(Line::Targets);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::events::seen::LongTest;
    use crate::runview::model::{Model, Planned};

    /// One target that usually takes 50 s started with the run.
    fn progress(origin: Instant) -> Progress {
        let plan = Planned {
            name: "web".into(),
            filter: None,
            median: Some(Duration::from_secs(50)),
            cases: Some(2),
            needs: Vec::new(),
        };
        let mut model = Model::new(origin, vec![plan]);
        model.start("web", origin);
        Progress {
            model: Some(model),
            command: "run",
            shares: true,
            ..Progress::default()
        }
    }

    fn hangs(p: &mut Progress, ran_ms: &[u64], now: Instant) {
        let test = |ran_ms: &u64| LongTest {
            test: format!("a::hangs {ran_ms}"),
            ran_ms: *ran_ms,
            usual_ms: Some(400),
            cap_ms: 900_000,
        };
        let model = p.model.as_mut().expect("a model");
        model.tests(("web", None), ran_ms.iter().map(test).collect(), now);
    }

    /// The lines of each look at these seconds, those for the queue's readers as `*`.
    fn looks(p: &mut Progress, mode: Mode, origin: Instant, at: &[u64]) -> Vec<String> {
        let text = |line| match line {
            Line::Out(text) => text,
            Line::Log(text) => format!("log {text}"),
            Line::Targets => "*".into(),
            line => panic!("{line:?}"),
        };
        let mut lines = Vec::new();
        for s in at {
            let now = origin + Duration::from_secs(*s);
            lines.extend(look(p, mode, origin, now).into_iter().map(text));
        }
        lines
    }

    #[test]
    fn an_agent_and_the_log_hear_once_of_a_test_that_hangs_and_the_queue_of_each_change() {
        let origin = Instant::now();
        let mut p = progress(origin);
        hangs(&mut p, &[2_000], origin + Duration::from_secs(3));
        assert!(looks(&mut p, Mode::Agent, origin, &[3, 4, 11]).is_empty());
        let said = "web: a::hangs 2000 has run 11s, usually within 400ms";
        let lines = looks(&mut p, Mode::Agent, origin, &[12, 13, 60]);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[0], format!("log +12.0s {said}\n"));
        assert_eq!(lines[1..], [format!("fastgate run: {said}"), "*".into()]);

        // A second test of the target is in the lines that come anyway.
        hangs(&mut p, &[2_000, 59_000], origin + Duration::from_secs(61));
        assert_eq!(looks(&mut p, Mode::Agent, origin, &[61]), ["*"]);
        // Both ended.
        hangs(&mut p, &[], origin + Duration::from_secs(62));
        assert_eq!(looks(&mut p, Mode::Agent, origin, &[62, 63]), ["*"]);
    }

    #[test]
    fn a_target_that_is_late_is_told_again_when_a_test_explains_it() {
        let origin = Instant::now();
        let mut p = progress(origin);
        let at = |s| origin + Duration::from_secs(s);
        let whole = "web has run 1m41s, usually 50s, and 2 of its tests are not back";
        let lines = looks(&mut p, Mode::Agent, origin, &[100, 101, 102]);
        assert_eq!(lines[1..], [format!("fastgate run: {whole}"), "*".into()]);
        hangs(&mut p, &[2_000], at(103));
        assert!(looks(&mut p, Mode::Agent, origin, &[103, 104]).is_empty());
        let lines = looks(&mut p, Mode::Agent, origin, &[112]);
        let said = "fastgate run: web: a::hangs 2000 has run 11s, usually within 400ms";
        assert_eq!(lines[1..], [said, "*"]);
    }

    #[test]
    fn a_person_reads_it_in_the_view_and_no_line_is_printed() {
        let origin = Instant::now();
        let mut p = progress(origin);
        let lines = looks(&mut p, Mode::Live, origin, &[101]);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("log ") && lines[1] == "*");
        assert_eq!(p.late_said.len(), 1, "the plain form of the view prints it");
        assert!(looks(&mut p, Mode::Live, origin, &[102, 200]).is_empty());
        assert_eq!(p.late_said.len(), 1);
    }

    #[test]
    fn the_looks_come_once_a_second_at_most() {
        let origin = Instant::now();
        let mut p = progress(origin);
        for ms in (0..3_000).step_by(100) {
            look(
                &mut p,
                Mode::Live,
                origin,
                origin + Duration::from_millis(ms),
            );
            let looked = p.looked.expect("a look");
            assert_eq!(
                (looked - origin).as_millis(),
                u128::from(ms / 1_000 * 1_000)
            );
        }
    }
}
