//! A Rust target that no pass answered all week, in a project whose other Rust targets reuse
//! passes. Most often that is a target which any edit in the checkout runs again.

use super::{Evidence, Saved, Suggestion, Try, Unit, Week, about, about_bytes};
use crate::copy::quote;
use crate::fmt;
use crate::model::speed::SpeedRow;
use crate::model::sum::{Ratio, Sum, ratio};
use crate::pages::setup::setting::changed;
use fastgate_status::ConfigView;

/// Lets a Rust target keep its pass over an edit outside its declared inputs.
pub(in crate::pages::improve) const LINE: &str = "cache-inputs = \"declared\"";

/// A target's name holds only letters, digits, `-` and `_`, so it needs no quotes.
fn table(target: &str) -> String {
    format!("[target.{target}]")
}

/// What the page asks a person to have in the file, so that a test can load it.
pub fn suggested_config(target: &str) -> String {
    format!("{}\n{LINE}\n", table(target))
}

/// Fewer full runs than this say little about how often a target could reuse.
const ENOUGH: usize = 10;
/// A target with one of these set either keeps its pass over such an edit already, or never can.
const BLOCKS: [&str; 2] = ["cache-inputs", "case-wrap"];

/// Nothing without the settings, which are only known of the project in view.
pub(super) fn all(week: &Week<'_>) -> Vec<Suggestion> {
    let here = week.cx.facts.here.as_deref();
    let here = here.filter(|id| week.cx.shows(id));
    let (Some(here), Ok(config)) = (here, week.cx.config()) else {
        return Vec::new();
    };
    let own = |r: &&SpeedRow| r.project == here && r.kind == "test" && is_rust(config, &r.target);
    let targets: Vec<&SpeedRow> = week.speed.iter().filter(own).collect();
    let Some(rate) = rate(&targets) else {
        return Vec::new();
    };
    let idle = targets
        .into_iter()
        .filter(|r| r.totals.reused == 0 && r.whole_runs >= ENOUGH && allowed(config, &r.target));
    idle.map(|r| one(week, config, r, rate)).collect()
}

/// How often the targets that reuse do so. Only a full pass could have been a reused one, so the
/// runs of one test and the failed ones do not count.
fn rate(targets: &[&SpeedRow]) -> Option<f64> {
    let reuse = targets.iter().filter(|r| r.totals.reused > 0);
    let (reused, all) = reuse.fold((0, 0), |(reused, all), r| {
        let skipped = r.totals.reused;
        (reused + skipped, all + skipped + r.whole_runs as u64)
    });
    (reused > 0).then(|| reused as f64 / all as f64)
}

/// What reuse would have skipped this week.
struct Skipped {
    /// Of 100 full runs, how many the other targets skip.
    percent: f64,
    runs: u64,
    skipped: u64,
    /// What one full run takes. `None`: not measured.
    usual: Option<u64>,
    /// What one run writes, on average over all of them.
    each: Option<f64>,
    time: Option<u64>,
    bytes: Option<u64>,
}

impl Skipped {
    fn of(week: &Week<'_>, r: &SpeedRow, rate: f64) -> Self {
        let full = r.whole_runs as u64;
        let skipped = (rate * full as f64).round() as u64;
        let each = match ratio(&r.totals.written, &Sum::exactly(r.totals.runs)) {
            Ratio::Exact(v) | Ratio::AtLeast(v) | Ratio::AtMost(v) => Some(v),
            Ratio::Unknown => None,
        };
        Self {
            percent: (rate * 100.0).round(),
            runs: full,
            skipped,
            usual: r.usual,
            each,
            time: r.usual.map(|ms| week.a_day(ms as f64, skipped)),
            bytes: each.map(|bytes| week.a_day(bytes, skipped)),
        }
    }

    fn worked(&self) -> Option<String> {
        let parts = |time: Option<String>, bytes: Option<String>| {
            let both: Vec<String> = [time, bytes].into_iter().flatten().collect();
            (!both.is_empty()).then(|| both.join(" and "))
        };
        let each = self.each.map(|bytes| fmt::disk(bytes as u64));
        let each = parts(self.usual.map(fmt::took), each)?;
        let bytes = self.bytes.map(|bytes| fmt::disk(about_bytes(bytes)));
        let day = parts(self.time.map(about), bytes)?;
        Some(format!(
            "{}% of {} full runs is {}. At {each} each, that is {day} a day.",
            self.percent, self.runs, self.skipped
        ))
    }
}

fn one(week: &Week<'_>, config: &ConfigView, r: &SpeedRow, rate: f64) -> Suggestion {
    let unit = Unit::of(r);
    let place = week.place(&unit);
    let less = Skipped::of(week, r, rate);
    let change = "Reuse a pass by declared inputs".to_owned();
    Suggestion {
        saves: Saved {
            time: less.time,
            bytes: less.bytes,
            once: None,
        },
        now: Some(week.takes(r)),
        evidence: Evidence::Fair,
        why: format!(
            "It reused no pass this week, because any edit runs it again. Reuse skips {}% of \
             the full runs of this project's other targets.",
            less.percent
        ),
        worked: less.worked(),
        first: Some(compare(&r.target)),
        add: Some(format!(
            "under {} in {}",
            table(&r.target),
            week.cx.facts.names.path(&file(config, &r.target))
        )),
        careful: Some((
            "Use --no-cache until it has agreed over some days of real changes.",
            "Without the line any edit runs the target again. With it, a file that the target \
             reads but does not declare can change, and the old pass would still count.",
        )),
        seen: Some(format!(
            "{} · none reused",
            fmt::count(r.whole_runs as u64, "full run", "full runs")
        )),
        ..Suggestion::new("reuse", &unit, place, change)
    }
}

/// It skips nothing. Without the config line it compares by the whole checkout instead. A wrong
/// pass shows only after a change to a file that is read and not declared, so two runs in a row
/// prove nothing.
fn compare(target: &str) -> Try {
    Try {
        command: format!("fastgate run --cache-shadow --json {}", quote(target)),
        folder: None,
        says: "Run it after real changes, over some days. It skips nothing, and its \
               \"agreement\" says whether the old pass was still right. Two runs with no change \
               between them always agree.",
    }
}

fn is_rust(config: &ConfigView, target: &str) -> bool {
    let runner = format!("target.{target}.runner");
    let found = config.rows.iter().find(|r| r.key == runner);
    found.is_some_and(|r| r.value.trim_matches('"') == "rust")
}

/// Whether nothing in its settings declares its inputs already, or forbids reuse.
fn allowed(config: &ConfigView, target: &str) -> bool {
    let table = format!("target.{target}.");
    let own = config.rows.iter().filter(|r| changed(r));
    let sets = |prefix: &str| own.clone().any(|r| r.key.starts_with(prefix));
    let blocked = own.clone().any(|r| {
        let Some(key) = r.key.strip_prefix(&table) else {
            return false;
        };
        // A list has one row for each of its items.
        match key.split(['.', '[']).next().unwrap_or(key) {
            // A key of declared inputs needs to know what each step reads.
            "needs" => !sets(&format!("step.{}.inputs", r.value.trim_matches('"'))),
            // Only through a wrapper does a Rust target reach a database, which no key holds.
            "wrap" => sets("database."),
            name => BLOCKS.contains(&name),
        }
    });
    // A target that a tree outside the checkout feeds cannot reuse.
    let outside = own.clone().any(|r| {
        let targets = r.key.starts_with("external.") && r.key.contains(".targets");
        targets && r.value.trim_matches('"') == target
    });
    !blocked && !outside
}

/// The file that holds the target's table, when it is a TOML file.
fn file(config: &ConfigView, target: &str) -> String {
    let table = format!("target.{target}.");
    let mut own = config.rows.iter().filter(|r| r.key.starts_with(&table));
    let found = own.find_map(|r| {
        let end = r.source.find(".toml:")?;
        Some(r.source[..end + ".toml".len()].to_owned())
    });
    found.unwrap_or_else(|| "fastgate.toml".into())
}
