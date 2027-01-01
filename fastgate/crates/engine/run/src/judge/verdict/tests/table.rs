//! Every state of the evidence against the verdict: each end of the run step, each state of the
//! report and of the selection, what streamed, and a fault met elsewhere. The oracle below states
//! the rule on its own, so a new kind of evidence has to be added to both, and a pass outside the
//! one clean row fails the test.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// Exit 0.
    Clean,
    /// Exit 100, as for failed cases.
    Failing,
    /// Ended in a way that is no test result.
    Crashed,
    /// Killed at the target's cap.
    Killed,
    /// The runner's own exit for a run of no case.
    NoCases,
    /// The run step never started.
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rows {
    /// `a` and `b` passed.
    AllPass,
    /// `a` failed, `b` passed.
    OneFails,
    /// A report with no case.
    Empty,
    Missing,
    Unreadable,
    /// `a` twice.
    Twice,
    /// A passed case `c` nobody selected.
    Extra,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sel {
    /// `a` and `b`.
    Two,
    Empty,
    Missed,
    Unbuilt,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Streamed {
    Nothing,
    /// `b` passed, as every report here says.
    Agrees,
    /// `z` failed, a case nothing selected or reported.
    Stray,
}

const ENDS: [End; 6] = [
    End::Clean,
    End::Failing,
    End::Crashed,
    End::Killed,
    End::NoCases,
    End::Never,
];
const ROWS: [Rows; 7] = [
    Rows::AllPass,
    Rows::OneFails,
    Rows::Empty,
    Rows::Missing,
    Rows::Unreadable,
    Rows::Twice,
    Rows::Extra,
];
const SELS: [Sel; 5] = [
    Sel::Two,
    Sel::Empty,
    Sel::Missed,
    Sel::Unbuilt,
    Sel::Unknown,
];
const STREAMS: [Streamed; 3] = [Streamed::Nothing, Streamed::Agrees, Streamed::Stray];

fn report(rows: Rows) -> Report {
    let p = |n: &str| r(n, Reported::Passed, 5);
    match rows {
        Rows::AllPass => Report::Read(vec![p("a"), p("b")]),
        Rows::OneFails => Report::Read(vec![r("a", Reported::Failed, 5), p("b")]),
        Rows::Empty => Report::Read(Vec::new()),
        Rows::Missing => Report::Missing,
        Rows::Unreadable => Report::Unreadable("cut off".into()),
        Rows::Twice => Report::Read(vec![p("a"), p("a"), p("b")]),
        Rows::Extra => Report::Read(vec![p("a"), p("b"), p("c")]),
    }
}

fn evidence(end: End, rows: Rows, sel: Sel, streamed: Streamed, fault: bool) -> Evidence {
    let why = |c: &'static fastgate_diag::Code| Diagnostic::error(c, "why");
    let selection = match sel {
        Sel::Two => Listing::Cases(vec![id("a"), id("b")]),
        Sel::Empty => Listing::Cases(Vec::new()),
        Sel::Missed => Listing::Missed(why(&code::FILTER_MATCHES_NOTHING)),
        Sel::Unbuilt => Listing::Unbuilt(why(&code::TARGET_FAILED)),
        Sel::Unknown => Listing::Unknown(why(&code::CANNOT_START)),
    };
    let run_end = |exit: Option<i32>| RunEnd {
        exit,
        killed: end == End::Killed,
        report: report(rows),
        crashed: end == End::Crashed,
        no_cases: end == End::NoCases,
    };
    let run_end = match end {
        End::Clean => Some(run_end(Some(0))),
        End::Failing => Some(run_end(Some(100))),
        End::Crashed => Some(run_end(Some(96))),
        End::Killed => Some(run_end(None)),
        End::NoCases => Some(run_end(Some(4))),
        End::Never => None,
    };
    let mut e = Evidence::new("t", selection, run_end);
    e.streamed = match streamed {
        Streamed::Nothing => Vec::new(),
        Streamed::Agrees => vec![r("b", Reported::Passed, 5)],
        Streamed::Stray => vec![r("z", Reported::Failed, 5)],
    };
    if fault {
        e.faults.push(Diagnostic::error(
            &code::INTERRUPTED,
            "a process could not be seen to end",
        ));
    }
    e.budget = Some(Duration::from_millis(100));
    e
}

/// The rule, stated apart from the judge: the exit each state of the evidence must give.
fn oracle(end: End, rows: Rows, sel: Sel, streamed: Streamed, fault: bool) -> u8 {
    let any_rows =
        end != End::Never && !matches!(rows, Rows::Empty | Rows::Missing | Rows::Unreadable);
    let read = !matches!(rows, Rows::Missing | Rows::Unreadable);
    if fault || matches!(end, End::Crashed | End::Killed) || sel == Sel::Unknown {
        return 3;
    }
    match sel {
        Sel::Two => {
            let clean = end != End::Never
                && read
                && !matches!(rows, Rows::Empty | Rows::Twice | Rows::Extra)
                && streamed != Streamed::Stray;
            match (clean, rows, end) {
                (false, _, _) => 3,
                (true, Rows::AllPass, End::Clean) => 0,
                (true, Rows::OneFails, End::Failing) => 1,
                _ => 3,
            }
        }
        Sel::Empty => {
            let clean = end != End::Never
                && (rows == Rows::Empty || (rows == Rows::Missing && end == End::NoCases))
                && streamed == Streamed::Nothing
                && matches!(end, End::Clean | End::NoCases);
            if clean { 1 } else { 3 }
        }
        Sel::Missed | Sel::Unbuilt => {
            let report_agrees = end == End::Never
                || rows == Rows::Empty
                || (rows == Rows::Missing && end == End::NoCases);
            let ran_nothing = report_agrees && !any_rows && streamed == Streamed::Nothing;
            let end_agrees = end != End::Failing;
            match (ran_nothing && end_agrees, sel) {
                (false, _) => 3,
                (true, Sel::Missed) => 2,
                (true, _) => 1,
            }
        }
        Sel::Unknown => 3,
    }
}

#[test]
fn every_state_of_the_evidence_gives_the_verdict_the_rule_names() {
    let mut passes = Vec::new();
    for end in ENDS {
        for rows in ROWS {
            for sel in SELS {
                for streamed in STREAMS {
                    for fault in [false, true] {
                        let state = (end, rows, sel, streamed, fault);
                        let v = decide(&evidence(end, rows, sel, streamed, fault));
                        let exit = fastgate_diag::exit_code(&v.diagnostics);
                        assert_eq!(
                            exit,
                            oracle(end, rows, sel, streamed, fault),
                            "{state:?}: {:?}",
                            codes(&v)
                        );
                        let status = match exit {
                            0 => TargetStatus::Passed,
                            1 if v.cases.iter().any(|c| c.status == CaseStatus::Failed)
                                || sel == Sel::Unbuilt =>
                            {
                                TargetStatus::Failed
                            }
                            1 | 2 => TargetStatus::NoTests,
                            _ => TargetStatus::NotRun,
                        };
                        assert_eq!(v.status, status, "{state:?}: {:?}", codes(&v));
                        assert_eq!(v.filter_missed, exit == 2, "{state:?}");
                        if v.status == TargetStatus::Passed {
                            passes.push(state);
                        }
                    }
                }
            }
        }
    }
    assert_eq!(
        passes,
        [
            (
                End::Clean,
                Rows::AllPass,
                Sel::Two,
                Streamed::Nothing,
                false
            ),
            (End::Clean, Rows::AllPass, Sel::Two, Streamed::Agrees, false),
        ],
        "only clean evidence of every case passing passes"
    );
}

#[test]
fn each_observation_failure_precludes_a_pass() {
    for name in [
        "report",
        "list",
        "inventory",
        "version",
        "version status",
        "pressure",
        "process scan",
        "config",
    ] {
        let mut e = evidence(End::Clean, Rows::AllPass, Sel::Two, Streamed::Agrees, false);
        let why = Diagnostic::error(&code::NOT_RUN, format!("could not read {name}"));
        match name {
            "report" => e.end.as_mut().expect("end").report = Report::Unreadable(name.to_owned()),
            "list" | "inventory" | "config" => e.selection = Listing::Unknown(why),
            "pressure" => e.pressure = Pressure::Unread(why.boxed()),
            "version" | "version status" => e.tool = ToolObservation::Failed(why),
            _ => e.faults.push(why),
        }
        assert_eq!(
            fastgate_diag::exit_code(&decide(&e).diagnostics),
            3,
            "{name}"
        );
    }
}
