//! The run's lines at 80 and 120 columns, compared with the committed screens in
//! `tests/run-screens.txt`. `FASTGATE_WRITE_SCREENS=1` writes that file again after a deliberate
//! change; read its diff before committing it.

use super::*;
use crate::theme::Scheme;
use ratatui::style::Color;

const SCREENS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/run-screens.txt");
const HEIGHT: u16 = 24;

fn theme() -> Theme {
    Theme::exact(Scheme::Violet)
}

fn said(verb: &str, tone: Tone, words: &[Fact], details: &[Fact]) -> Said {
    Said {
        verb: verb.into(),
        tone,
        words: words.to_vec(),
        details: details.to_vec(),
    }
}

fn selected() -> Said {
    said(
        "Selected",
        Tone::Accent,
        &[Fact::plain("4 checks"), Fact::dim("in 0.1s")],
        &[Fact::dim("for the changes since HEAD~1")],
    )
}

fn waited() -> Said {
    said(
        "Waited",
        Tone::Warn,
        &[Fact::dim("35s"), Fact::plain("for the queue")],
        &[],
    )
}

fn bar(name: &str, done: Option<f64>, details: &[Fact]) -> Bar {
    Bar {
        name: name.into(),
        done,
        details: details.to_vec(),
    }
}

fn queued() -> Board {
    let warn = |text: &str| Fact::new(text, Tone::Warn);
    Board {
        now: said(
            "Waiting",
            Tone::Warn,
            &[warn("for the queue: 2nd of 3")],
            &[
                warn("needs 4 cores and 6 GiB"),
                warn("~35s"),
                Fact::dim("for memory"),
            ],
        ),
        bars: Vec::new(),
        notes: vec![
            "behind harbor-3c1d2e4f5a6b api 2m22s of 3m00s".into(),
            "behind fastgate-77ab01cd23ef parity 31s of unknown".into(),
        ],
        failure: None,
    }
}

fn running(failure: Option<&str>) -> Board {
    let failed = Fact::new("1 failed", Tone::Bad);
    Board {
        now: said(
            "Running",
            Tone::Accent,
            &[Fact::plain("1/4 checks")],
            &[
                Fact::plain("812/1,203 cases"),
                failed.clone(),
                Fact::dim("1m02s"),
                Fact::dim("~40s left"),
            ],
        ),
        bars: vec![
            bar(
                "portal-access",
                Some(0.69),
                &[
                    Fact::plain("412/600"),
                    failed,
                    Fact::dim("41s"),
                    Fact::dim("~12s left"),
                ],
            ),
            bar(
                "web",
                Some(0.3),
                &[
                    Fact::plain("120/400"),
                    Fact::dim("20s"),
                    Fact::dim("~38s left"),
                ],
            ),
            bar(
                "parity",
                None,
                &[
                    Fact::dim("building"),
                    Fact::dim("8s"),
                    Fact::dim("~1m10s left"),
                ],
            ),
        ],
        notes: Vec::new(),
        failure: failure.map(str::to_owned),
    }
}

fn no_history() -> Board {
    Board {
        now: said(
            "Running",
            Tone::Accent,
            &[Fact::plain("0/2 checks")],
            &[
                Fact::plain("412 cases"),
                Fact::dim("41s"),
                Fact::dim("time left unknown"),
            ],
        ),
        bars: vec![
            bar(
                "unit",
                None,
                &[
                    Fact::plain("412 cases"),
                    Fact::dim("41s"),
                    Fact::dim("left unknown"),
                ],
            ),
            bar(
                "lint",
                None,
                &[
                    Fact::dim("building"),
                    Fact::dim("12s"),
                    Fact::dim("left unknown"),
                ],
            ),
        ],
        notes: Vec::new(),
        failure: None,
    }
}

const FAILURE: &str =
    "✗ portal-access access::grants::denies_expired src/grants.rs:88 left 3, right 4";

fn ended(mark: Mark, name: &str, details: &[Fact], failure: Option<&str>) -> Ended {
    Ended {
        mark,
        name: name.into(),
        details: details.to_vec(),
        failure: failure.map(str::to_owned),
    }
}

fn green() -> Summary {
    Summary {
        targets: vec![
            ended(
                Mark::Passed,
                "portal-access",
                &[Fact::plain("600 cases"), Fact::dim("1m02s")],
                None,
            ),
            ended(
                Mark::Passed,
                "web",
                &[Fact::plain("400 cases"), Fact::dim("41s")],
                None,
            ),
            ended(Mark::Cached, "docs", &[Fact::dim("cached")], None),
            ended(
                Mark::Passed,
                "parity",
                &[Fact::plain("203 cases"), Fact::dim("1m10s")],
                None,
            ),
        ],
        warnings: Vec::new(),
        verdict: said(
            "Passed",
            Tone::Ok,
            &[Fact::plain("4 checks"), Fact::dim("in 1m42s")],
            &[
                Fact::plain("1,203 cases"),
                Fact::dim("1 cached"),
                Fact::dim("width 1.4 of 32"),
                Fact::dim("waiting 35%"),
            ],
        ),
        tail: vec![(
            "log".into(),
            "/home/u/.fastgate/runs/harbor-3c1d2e4f5a6b/logs/20261201T153012-a1f3/run.log".into(),
        )],
    }
}

fn red() -> Summary {
    let failure = "access::grants::denies_expired src/grants.rs:88 left 3, right 4";
    Summary {
        targets: vec![
            ended(
                Mark::Failed,
                "portal-access",
                &[
                    Fact::new("600 cases, 3 failed", Tone::Bad),
                    Fact::dim("1m02s"),
                ],
                Some(failure),
            ),
            ended(
                Mark::Passed,
                "web",
                &[Fact::plain("400 cases"), Fact::dim("41s")],
                None,
            ),
            ended(Mark::Cached, "docs", &[Fact::dim("cached")], None),
            ended(Mark::NotRun, "parity", &[Fact::dim("not run")], None),
        ],
        warnings: Vec::new(),
        verdict: said(
            "Failed",
            Tone::Bad,
            &[Fact::plain("1 of 4 checks"), Fact::dim("in 1m42s")],
            &[
                Fact::plain("1,000 cases, 3 failed"),
                Fact::dim("1 cached"),
                Fact::dim("1 not run"),
                Fact::dim("width unknown"),
            ],
        ),
        tail: vec![
            ("next".into(), "fix src/grants.rs:88".into()),
            (
                "log".into(),
                "/home/u/.fastgate/runs/harbor-3c1d2e4f5a6b/logs/20261201T153012-a1f3/run.log"
                    .into(),
            ),
        ],
    }
}

fn screen(phases: &[Said], board_or_summary: Result<&Board, &Summary>, w: u16, h: u16) -> String {
    let t = theme();
    let mut lines: Vec<Line<'static>> = phases.iter().map(|p| phase(p, w, &t)).collect();
    lines.extend(match board_or_summary {
        Ok(b) => board(b, 0, w, h, &t),
        Err(s) => summary(s, w, &t),
    });
    plain(&lines)
}

fn screens() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let both = [selected(), waited()];
    for w in [80, 120] {
        let mut add = |name: &str, text: String| out.push((format!("{name}, {w} columns"), text));
        add("Queued", screen(&both[..1], Ok(&queued()), w, HEIGHT));
        add("Running", screen(&both, Ok(&running(None)), w, HEIGHT));
        add(
            "A failure",
            screen(&both, Ok(&running(Some(FAILURE))), w, HEIGHT),
        );
        add("Green", screen(&both, Err(&green()), w, HEIGHT));
        add("Red", screen(&both, Err(&red()), w, HEIGHT));
        add(
            "No history",
            screen(&both[..1], Ok(&no_history()), w, HEIGHT),
        );
    }
    out.push((
        "A short terminal folds the bars, 80 by 5".into(),
        screen(&[], Ok(&running(Some(FAILURE))), 80, 5),
    ));
    out
}

#[test]
fn every_run_screen_matches_the_committed_screens() {
    let now: String = screens()
        .iter()
        .map(|(name, text)| format!("=== {name} ===\n{text}"))
        .collect();
    if std::env::var_os("FASTGATE_WRITE_SCREENS").is_some() {
        std::fs::write(SCREENS, &now).expect("writing the screens");
        return;
    }
    let committed = std::fs::read_to_string(SCREENS).unwrap_or_default();
    if committed != now {
        let first = committed
            .lines()
            .zip(now.lines())
            .position(|(a, b)| a != b)
            .unwrap_or(committed.lines().count().min(now.lines().count()));
        let context: Vec<&str> = now.lines().skip(first.saturating_sub(2)).take(6).collect();
        panic!(
            "the run screens differ from {SCREENS} at line {}:\n{}\nrun with FASTGATE_WRITE_SCREENS=1 to write them again",
            first + 1,
            context.join("\n")
        );
    }
}

#[test]
fn a_warning_stands_whole_before_the_verdict_with_its_word_in_colour() {
    let long = format!("warning FG2044  a1b2c3d4  {}: 3 files", "deep/".repeat(20));
    let mut green = green();
    green.warnings = vec![long.clone(), "  next: fastgate explain FG2044".into()];
    let (t, width) = (theme(), 40);
    let lines = summary(&green, width, &t);
    let text: Vec<String> = lines
        .iter()
        .map(|l| plain(std::slice::from_ref(l)))
        .collect();
    let at = text.iter().position(|line| line.trim_end() == long);
    let at = at.unwrap_or_else(|| panic!("whole: {text:?}"));
    let verdict = text.iter().position(|line| line.starts_with("Passed"));
    assert_eq!(verdict, Some(at + 2), "{text:?}");
    let word = &lines[at].spans[0];
    assert_eq!(word.content, "warning");
    assert_eq!(word.style.fg, Tone::Warn.style(&t).fg);
}

#[test]
fn no_line_reaches_the_last_column_so_none_wraps() {
    for w in [40u16, 80, 120] {
        let t = theme();
        let mut lines = board(&running(Some(FAILURE)), 3, w, HEIGHT, &t);
        lines.extend(board(&queued(), 3, w, HEIGHT, &t));
        lines.extend(summary(&red(), w, &t).into_iter().filter(|l| {
            let text = plain(std::slice::from_ref(l));
            !text.starts_with("next:") && !text.starts_with("log:")
        }));
        for line in lines {
            assert!(line.width() < usize::from(w), "{w}: {line:?}");
        }
    }
}

fn fg_of(lines: &[Line<'_>], text: &str) -> Option<Color> {
    lines
        .iter()
        .flat_map(|l| l.spans.iter())
        .find(|s| s.content == text)
        .and_then(|s| s.style.fg)
}

#[test]
fn a_target_ends_with_the_sign_and_colour_that_the_live_view_gives_its_result() {
    let t = theme();
    for (mark, status) in [
        (Mark::Passed, outcome::PASSED),
        (Mark::Failed, outcome::FAILED),
        (Mark::NotRun, outcome::NOT_RUN),
    ] {
        let (sign, tone) = mark.glyph();
        let (shown, word, role) = outcome(status);
        assert_eq!((sign, tone.style(&t)), (shown, t.style(role)), "{word}");
    }
}

#[test]
fn each_mark_takes_its_meaning_from_the_theme() {
    for scheme in [Scheme::Violet, Scheme::Terminal] {
        let t = Theme::exact(scheme);
        let lines = summary(&red(), 120, &t);
        assert_eq!(fg_of(&lines, "✗"), Some(t.bad()));
        assert_eq!(fg_of(&lines, "✓"), Some(t.ok()));
        assert_eq!(fg_of(&lines, "↺"), Some(t.info()));
        assert_eq!(fg_of(&lines, "!"), Some(t.warn()));
        let verdict = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content == "Failed")
            .expect("the verdict's verb");
        assert!(verdict.style.add_modifier.contains(Modifier::BOLD));
        let board = board(&queued(), 0, 120, HEIGHT, &t);
        assert_eq!(
            fg_of(&board, "Waiting"),
            Some(t.warn()),
            "the queue line is yellow"
        );
    }
    let terminal = summary(&red(), 120, &Theme::exact(Scheme::Terminal));
    assert_eq!(
        fg_of(&terminal, "✓"),
        Some(Color::Green),
        "the terminal's own 16 colours"
    );
}

#[test]
fn colour_comes_as_escapes_and_plain_text_has_none() {
    let lines = summary(&red(), 120, &theme());
    let coloured = ansi(&lines);
    let bare = plain(&lines);
    assert!(coloured.contains("\u{1b}["), "{coloured:?}");
    assert!(!bare.contains('\u{1b}'), "{bare:?}");
    let stripped: String = strip(&coloured);
    assert_eq!(stripped, bare, "the same lines either way");
}

/// The text with every `ESC [ … letter` sequence taken out.
fn strip(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn the_painter_goes_back_over_its_own_rows_and_no_further() {
    let t = theme();
    let mut p = Painter::new(Vec::new());
    p.above(&[phase(&selected(), 80, &t)], 80).expect("print");
    p.draw(&board(&running(None), 0, 80, HEIGHT, &t), 80)
        .expect("draw");
    p.draw(&board(&queued(), 1, 80, HEIGHT, &t), 80)
        .expect("redraw");
    // The terminal narrowed to 30: a board line of up to 79 columns now takes up to 3 rows.
    p.clear(30).expect("clear");
    let out = String::from_utf8(p.into_inner()).expect("UTF-8");
    let ups: Vec<&str> = out
        .match_indices("\u{1b}[")
        .filter_map(|(at, _)| {
            let rest = &out[at + 2..];
            let end = rest.find(|c: char| !c.is_ascii_digit())?;
            (rest[end..].starts_with('F')).then(|| &rest[..end])
        })
        .collect();
    assert_eq!(
        ups[0], "4",
        "back over the running board's four rows: {out:?}"
    );
    assert!(
        ups[1].parse::<usize>().expect("rows") > 3,
        "wrapped rows counted"
    );
    assert_eq!(ups.len(), 2, "the first print had no board to go back over");
}
