//! What `?` says of the Disk page and of its selected row.

use super::columns::{head, ranges};
use super::detail::disk_took;
use super::life;
use super::rows::{Amount, Row, What, place};
use crate::cx::Cx;
use crate::fmt;

pub(super) const ABOUT: &str = "Who writes to the disk. fastgate counts each run's own writes, and \
                                the system counts everything, so the two can be held against each \
                                other.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Project storage",
        "In fastgate's home, the largest project first. Builds include lint. Next estimates the daily cleanup. When space is low, preview cache cleanup first. A removal preview includes history and is only for missing or long-unused checkouts.",
    ),
    (
        "Space",
        "Critical at or below the configured floor. Watch below 5% free. Otherwise fine. This is the disk holding fastgate's home.",
    ),
    (
        "GB",
        "1,000,000,000 bytes, as disk makers count. Memory on the other pages is in GiB.",
    ),
    (
        "902 GB+",
        "At least this much: some check runs could not be measured.",
    ),
    (
        "~3,468 GB",
        "Worked out, not counted: the whole disk less fastgate's runs, or what reuse saved.",
    ),
    (
        "Written",
        "What the checks wrote in all: to the SSD and to RAM.",
    ),
    (
        "SSD",
        "What the checks wrote to the disk. By check, By worktree and A run count this too.",
    ),
    (
        "RAM",
        "What compilers wrote to the RAM build cache. Copies that fastgate saves from there to \
         the SSD later are in no check's bytes.",
    ),
    (
        "Reused",
        "What the checks whose earlier pass was reused would have written: the middle of each \
         one's last ten passes. Lint and type checks that a gate reused have no number here.",
    ),
    (
        "Saved",
        "RAM and Reused together: what did not go to the SSD.",
    ),
    ("Cached", "Saved, as a part of Saved and SSD together."),
    (
        "A run",
        "What one command wrote on average, such as one gate. A stopped run counts too, because \
         it wrote.",
    ),
    (
        "Ran, Each",
        "How often the checks ran in these days, and what one of them wrote each time on average.",
    ),
    (
        "Reuses",
        "How often an earlier pass answered in place of the check, which then wrote nothing.",
    ),
    (
        "Folders",
        "What the build folders hold now: target, and apps/*/target, in every worktree.",
    ),
    (
        "unused",
        "No fastgate run used the worktree for 7 days or longer. A build by hand is not seen.",
    ),
    (
        "Disk wear",
        "How much of the life its maker promised is used up, as the disk says itself.",
    ),
];

pub(super) fn of(cx: &Cx<'_>, row: Option<&Row>) -> Vec<(String, String)> {
    let mut said = Vec::new();
    let mut say = |name: &str, text: String| said.push((name.to_owned(), text));
    if let Some(row) = row {
        of_row(cx, row, &mut say);
    }
    if let Ok(builds) = cx.builds() {
        let ms = i64::try_from(builds.measured_at_ms).unwrap_or(i64::MAX);
        let ago = cx.facts.time.ago(ms);
        say(
            "Folder sizes",
            format!("Measured {ago}. They are measured every 30 minutes."),
        );
        for line in builds.unknown.iter().take(3) {
            say("", format!("Not measured: {line}"));
        }
    }
    let disk = cx.disks().ok().and_then(|d| life::home(d).ok());
    if let Some(why) = disk.and_then(|v| v.wear.why()) {
        say("Disk wear", format!("{}: {why}.", fmt::UNKNOWN));
    }
    said
}

fn of_row(cx: &Cx<'_>, row: &Row, say: &mut impl FnMut(&str, String)) {
    of_bytes(cx, row, say);
    let wrote = &row.wrote[place(cx.range())];
    if let Err((_, why)) = &row.share
        && !matches!(wrote, Amount::Unknown(_) | Amount::Not)
        && row.what != What::Whole
    {
        say("Share", format!("{}: {why}.", fmt::UNKNOWN));
    }
    for range in ranges(cx) {
        if let Amount::Unknown(why) = &row.wrote[place(range)]
            && range != cx.range()
        {
            say(&head(cx, range), format!("{}: {why}.", fmt::UNKNOWN));
        }
    }
    if let Amount::Unknown(why) = &row.folders {
        say("Folders", format!("{}: {why}.", fmt::UNKNOWN));
    }
}

/// What is missing from its bytes in the range looked at, or more than that in them.
fn of_bytes(cx: &Cx<'_>, row: &Row, say: &mut impl FnMut(&str, String)) {
    match &row.wrote[place(cx.range())] {
        Amount::Unknown(why) => say("Wrote", format!("{}: {why}.", fmt::UNKNOWN)),
        Amount::Of(sum) if !sum.exact() && row.what == What::Whole => {
            let why = "Some days, or a part of one, were not counted.";
            say("Wrote", format!("At least this much. {why}"));
        }
        Amount::Of(sum) if !sum.exact() => {
            let of = fmt::count(sum.of, "check run", "check runs");
            let missing = fmt::number(sum.missing);
            say(
                "Wrote",
                format!("{missing} of {of} were not measured, so the true number is higher."),
            );
        }
        Amount::About(_) => say(
            "Wrote",
            "The whole disk less what fastgate's runs wrote. What a run wrote and could not be \
             measured is in here."
                .into(),
        ),
        _ => {}
    }
    let (w, time) = (cx.range().window(), &cx.facts.time);
    let took = disk_took(cx, row).filter(|took| took.earlier(w) > 0);
    if let Some(took) = took {
        let since = life::since(time, took.since_ms);
        let text = format!(
            "The disk's bytes are counted {since}, when the last run before these days ended."
        );
        say("Counted", text);
    }
}
