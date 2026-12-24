//! What a report says of the run graph beside the passes, for one thing that the command worked on,
//! with the time that it took. The history keeps it longer than the report is kept.

use crate::runview::costs::InReport;
use crate::runview::facts::Facts;
use crate::runview::rows;
use fastgate_analytics::commands::Beside;
use fastgate_cache::ordinary::compared::{Compared, Together};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

/// What is said of work without a comparison, whether its run did not ask the graph or a pass that
/// matched could not be used after all.
const NONE_KEPT: &str = "the run has no comparison of it";

/// `None` for what never started and what no graph was asked about, because neither the graph nor
/// the passes had anything to answer.
pub(crate) fn beside(of: InReport<'_>) -> Option<Beside> {
    let reused = is_reused(of.row);
    let ran = !reused && !time_of(of.row).is_zero();
    let compared = Compared::deserialize(&of.row["cache"]["graph"]).ok();
    if compared.is_none() && !ran && !reused {
        return None;
    }
    let compared = compared.unwrap_or_else(|| Compared {
        why: Some(NONE_KEPT.to_owned()),
        ..Compared::new(Together::NotCompared)
    });
    let saw = Some(compared.saw.join("; ")).filter(|saw| !saw.is_empty());
    Some(Beside {
        kind: of.kind.to_owned(),
        target: of.target.to_owned(),
        part: of.part.map(str::to_owned),
        result: word(compared.result)?,
        ran,
        origin: compared.origin,
        ended: compared.afterwards.and_then(word),
        why: compared.why.or(saw),
        time: (!reused).then(|| own_time(of.row)),
        core: (!reused).then(|| core_time(&of, ran)).flatten(),
    })
}

/// The word that a report writes for it, which the history keeps too.
fn word(said: impl serde::Serialize) -> Option<String> {
    let word = serde_json::to_value(said).ok()?;
    word.as_str().map(str::to_owned)
}

fn is_reused(row: &Value) -> bool {
    row["reused"]["origin"].is_string()
}

/// A checker's row counts whole milliseconds, a target's has parts of one.
fn time_of(row: &Value) -> Duration {
    let ms = row["wall_ms"].as_f64().or_else(|| row["millis"].as_f64());
    let ms = ms.filter(|ms| *ms > 0.0).unwrap_or_default();
    Duration::try_from_secs_f64(ms / 1000.0).unwrap_or_default()
}

fn own_time(row: &Value) -> Duration {
    let waited = Facts::read(row).others_wait_ms.unwrap_or(0);
    time_of(row).saturating_sub(Duration::from_millis(waited))
}

/// A report counts the processor time of a whole target. It is that of a part only where no other
/// part ran.
fn core_time(of: &InReport<'_>, ran: bool) -> Option<Duration> {
    if !ran {
        return Some(Duration::ZERO);
    }
    let ran = |part: &&Value| !is_reused(part) && !time_of(part).is_zero();
    if of.part.is_some() && rows(of.whole, "parts").filter(ran).count() > 1 {
        return None;
    }
    Facts::read(of.whole).cpu_ms.map(Duration::from_millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_cache::ordinary::compared::Afterwards;
    use serde_json::json;

    fn ms(n: u64) -> Option<Duration> {
        Some(Duration::from_millis(n))
    }

    fn of(row: &Value) -> Option<Beside> {
        beside(InReport {
            kind: "test",
            target: "t",
            part: None,
            row,
            whole: row,
        })
    }

    #[test]
    fn a_row_says_how_both_answers_stand_and_what_it_took() {
        let row = json!({
            "name": "t", "wall_ms": 100.5, "cpu_ms": 250, "others_wait_ms": 20,
            "cache": {"graph": {
                "result": "only_graph_reuses", "origin": "0-1", "afterwards": "wrong_green",
                "saw": ["another tools", "a.txt changed"],
            }},
        });
        let read = of(&row).expect("a row");
        let expected = Beside {
            kind: "test".into(),
            target: "t".into(),
            part: None,
            result: Beside::ONLY_GRAPH_REUSES.into(),
            ran: true,
            origin: Some("0-1".into()),
            ended: Some(Beside::WRONG_GREEN.into()),
            why: Some("another tools; a.txt changed".into()),
            time: Some(Duration::from_micros(80_500)),
            core: ms(250),
        };
        assert_eq!(read, expected);
    }

    #[test]
    fn what_nobody_compared_says_so_and_what_never_was_at_work_is_left_out() {
        let checker = json!({"name": "ruff", "millis": 40});
        let read = of(&checker).expect("it ran");
        assert_eq!(read.result, Beside::NOT_COMPARED);
        assert_eq!(read.why.as_deref(), Some(NONE_KEPT));
        assert_eq!((read.ran, read.time, read.core), (true, ms(40), None));

        let answered = json!({"name": "t", "wall_ms": 3.0, "reused": {"origin": "0-1"}});
        let read = of(&answered).expect("a pass answered");
        assert_eq!((read.ran, read.time, read.core), (false, None, None));

        assert_eq!(of(&json!({"name": "t", "wall_ms": 0.0})), None);
        let late = json!({
            "name": "t", "wall_ms": 0.0,
            "cache": {"graph": {"result": "both_run", "why": "new"}},
        });
        let read = of(&late).expect("the graph was asked");
        assert_eq!((read.ran, read.time, read.core), (false, ms(0), ms(0)));
    }

    #[test]
    fn a_part_has_the_processor_time_of_its_target_only_when_it_ran_alone() {
        let core = |other: Value| {
            let part = json!({"name": "one", "wall_ms": 5.0});
            let whole = json!({"name": "t", "cpu_ms": 9, "parts": [part, other]});
            let read = beside(InReport {
                kind: "test",
                target: "t",
                part: Some("one"),
                row: &whole["parts"][0],
                whole: &whole,
            });
            read.expect("it ran").core
        };
        let reused = json!({"name": "two", "wall_ms": 1.0, "reused": {"origin": "0-1"}});
        assert_eq!(core(reused), ms(9));
        assert_eq!(core(json!({"name": "two", "status": "not_run"})), ms(9));
        assert_eq!(core(json!({"name": "two", "wall_ms": 5.0})), None);
    }

    #[test]
    fn the_history_and_the_reports_have_the_same_words() {
        let results = [
            (Together::BothReuse, Beside::BOTH_REUSE),
            (Together::BothRun, Beside::BOTH_RUN),
            (Together::OnlyPassesReuse, Beside::ONLY_PASSES_REUSE),
            (Together::OnlyGraphReuses, Beside::ONLY_GRAPH_REUSES),
            (Together::NotCompared, Beside::NOT_COMPARED),
        ];
        for (said, kept) in results {
            assert_eq!(word(said).as_deref(), Some(kept));
        }
        let ends = [
            (Afterwards::Same, Beside::SAME),
            (Afterwards::OtherCases, Beside::OTHER_CASES),
            (Afterwards::Red, Beside::RED),
            (Afterwards::WrongGreen, Beside::WRONG_GREEN),
            (Afterwards::Unknown, Beside::UNKNOWN),
        ];
        for (said, kept) in ends {
            assert_eq!(word(said).as_deref(), Some(kept));
        }
    }
}
