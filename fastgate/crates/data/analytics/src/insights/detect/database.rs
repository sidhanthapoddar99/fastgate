//! A database whose server costs more processor time than another image of the same PostgreSQL.

use super::{Insight, SERVER, Target, count, latest, median, printable};

/// Evidence: the most that one run of the target wins.
pub(super) const MOST: &str = "most_saved_ms";
/// How much less time Debian took than Alpine for a run of 400 small tests that did little beside
/// their queries. A target that also does other work wins less.
const LESS_TIME_BP: u64 = 2_500;
/// Less than half a second per run is not worth a change of the image.
const MIN_SAVED_MS: u64 = 500;

/// The C library of Alpine gives memory back to the system after nearly each statement, and the
/// server asks for it again in the next one.
pub(super) fn detect(target: &Target) -> Option<Insight> {
    let database = target.database.as_ref()?;
    if !database.version.contains("-linux-musl") {
        return None;
    }
    let runs = latest(&target.own.most_ms);
    let median = median(runs)?;
    let saved = median.saturating_mul(LESS_TIME_BP) / 10_000;
    let message = format!(
        "Run the database of {} on a Debian image of PostgreSQL. On `{}`, which is built with the C \
         library of Alpine, the server gives memory back to the system after nearly each statement. \
         In our measurement with a small project of 400 tests, Debian took 28% less processor time \
         and 25% less time. Debian sorts text in another order. `initdb-args = \
         [\"--locale=C.UTF-8\"]` keeps the order of Alpine.",
        printable(&target.name),
        printable(&database.image),
    );
    let evidence = [
        ("median_ms", median),
        (MOST, saved),
        ("samples", count(runs.len())),
    ];
    (saved >= MIN_SAVED_MS)
        .then(|| Insight::new(SERVER, target.unit(), None, evidence, saved, message))
}
