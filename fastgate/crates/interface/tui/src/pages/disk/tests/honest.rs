//! What each number is taken over: which days, whose runs, and which disk.

use super::{WIDE, at, builds, disk, disks, line, numbers};
use crate::testing::{busy, fits, sample, story};
use fastgate_status::{Commands, Part, Status, WorktreeBuild};

const HOUR: i64 = 3_600_000;

pub(super) fn commands(doc: &mut Status) -> &mut Commands {
    match &mut doc.commands {
        Some(Part::Read(commands)) => commands,
        _ => panic!("the story has commands"),
    }
}

/// The sentence that opens the selected row's detail, in the box beside the table.
pub(super) fn title(screen: &str) -> String {
    let mut rows = screen.lines().skip_while(|l| !l.contains("╭ Who wrote"));
    let head = rows.next();
    assert!(
        head.is_some_and(|l| l.contains("╮ ╭ Details")),
        "a detail beside the table in\n{screen}"
    );
    // The detail's own text on each row: what stands between the last two edges.
    let text = |l: &str| {
        let parts: Vec<&str> = l.split('│').collect();
        parts
            .get(parts.len().saturating_sub(2))
            .map_or("", |p| p.trim())
            .to_owned()
    };
    // The sentence wraps at single spaces; the facts under it stand apart from their names.
    let said: Vec<String> = rows
        .map(text)
        .take_while(|t| !t.is_empty() && !t.contains("  "))
        .collect();
    said.join(" ")
}

/// A line of the last days in the detail, from its day's name to the box's edge.
pub(super) fn day<'a>(screen: &'a str, name: &str) -> &'a str {
    let mut days = screen.lines().skip_while(|l| !l.contains("│ Day "));
    let found = days.find_map(|l| {
        l.split('│')
            .map(str::trim_start)
            .find(|c| c.starts_with(name))
    });
    found.unwrap_or_else(|| panic!("no day {name:?} in\n{screen}"))
}

#[test]
fn a_day_of_the_whole_disk_is_over_the_days_it_was_counted() {
    let screen = at(&story(), "5 t end", WIDE);
    let says = "The whole disk took 4,870 GB in the 7 days it was counted, 695 GB a day";
    assert!(title(&screen).contains(says), "{screen}");
    let week = at(&story(), "5 end", WIDE);
    assert!(title(&week).contains("took 4,870 GB in 7 days, 695 GB a day"));
}

#[test]
fn a_disk_with_a_part_of_a_day_missing_has_no_average() {
    let mut doc = story();
    disk(&mut doc).days[2].partial = true;
    let screen = at(&doc, "5 end", WIDE);
    assert!(title(&screen).contains("took at least 4,870 GB in 7 days"));
    assert!(!title(&screen).contains("a day"), "{screen}");
}

#[test]
fn the_average_of_a_floor_is_a_floor() {
    let screen = at(&story(), "5", WIDE);
    let says = "harbor wrote at least 902 GB in 7 days, at least 128 GB a day";
    assert!(title(&screen).contains(says), "{screen}");
    let exact = at(&story(), "5 down", WIDE);
    assert!(title(&exact).contains("fastgate wrote 411 GB in 7 days, 58.7 GB a day"));
}

/// The story on a Saturday whose last run before it was on Wednesday evening.
pub(super) fn after_a_rest() -> Status {
    let mut doc = story();
    let c = commands(&mut doc);
    c.targets.retain(|d| !(1..=2).contains(&d.age));
    c.days.retain(|d| !(1..=2).contains(&d.age));
    let days = &mut disk(&mut doc).days;
    days.retain(|d| !(1..=2).contains(&d.age));
    days[0].since_ms -= 2 * 24 * HOUR + 5 * HOUR;
    doc
}

#[test]
fn today_with_earlier_days_in_it_says_since_when_and_gives_no_share() {
    let doc = after_a_rest();
    let screen = at(&doc, "5 t t", WIDE);
    assert!(screen.contains("since Wed 19:00"), "{screen}");
    let head = line(&screen, "WHO WROTE");
    assert!(
        head.contains(" SINCE WED ") && !head.contains("  TODAY  "),
        "{head}"
    );
    assert!(
        screen.contains("share unknown: older days"),
        "no share of today\n{screen}"
    );
    assert!(
        !numbers(&screen, "harbor").join(" ").contains('%'),
        "{screen}"
    );
    assert_eq!(numbers(&screen, "everything else")[0], "unknown");
    assert!(day(&screen, "since Wed").contains("611"), "{screen}");
    let whole = at(&doc, "5 t t end", WIDE);
    let says = "The whole disk took 611 GB since Wed 19:00, 203 GB a day";
    assert!(title(&whole).contains(says), "{whole}");
    let why = at(&doc, "5 t t end up ?", WIDE);
    assert!(why.contains("so earlier days are in it"), "{why}");
}

#[test]
fn a_column_is_since_an_earlier_day_only_when_no_run_wrote_in_between() {
    let mut doc = after_a_rest();
    commands(&mut doc).targets = commands(&mut story()).targets.clone();
    let screen = at(&doc, "5 t t", WIDE);
    assert!(line(&screen, "WHO WROTE").contains(" TODAY "), "{screen}");
}

#[test]
fn a_past_day_names_the_days_that_its_bytes_are_from() {
    let mut doc = story();
    let days = &mut disk(&mut doc).days;
    days.retain(|d| !(2..=3).contains(&d.age));
    days[1].since_ms -= 2 * 24 * HOUR + 5 * HOUR;
    let screen = at(&doc, "5", WIDE);
    assert!(day(&screen, "Tue–Fri").contains("637"), "{screen}");
    assert!(day(&screen, "Today").contains("611"), "{screen}");
}

#[test]
fn an_evening_before_today_is_named_beside_the_share() {
    let mut doc = story();
    disk(&mut doc).days[0].since_ms -= 5 * HOUR;
    let screen = at(&doc, "5", WIDE);
    assert!(screen.contains("30% of the disk since Fri"), "{screen}");
    assert!(screen.contains("since Fri 19:00"), "{screen}");
    assert!(line(&screen, "WHO WROTE").contains("TODAY"), "{screen}");
    let whole = at(&doc, "5 t t end", WIDE);
    let took = "The whole disk took 611 GB since Fri 19:00";
    // Nothing follows the time in the sentence: no share and no amount a day.
    let said = title(&whole);
    assert!(
        said.contains(took) && !said.contains(&format!("{took},")),
        "{whole}"
    );
    let says = at(&doc, "5 t t end ?", WIDE);
    assert!(says.contains("are counted since Fri 19:00"), "{says}");
}

#[test]
fn a_stopped_run_counts_in_what_one_run_writes() {
    let mut doc = story();
    let runs = |doc: &Status| {
        let cells = numbers(&at(doc, "5", WIDE), "fastgate");
        (
            cells[cells.len() - 3].clone(),
            cells[cells.len() - 2].clone(),
        )
    };
    let before = runs(&doc).0.parse::<u32>().expect("a count");
    let fastgate = commands(&mut doc).days.iter_mut();
    let mut today = fastgate.filter(|d| d.age == 0 && d.project.starts_with("fastgate"));
    today.next().expect("today").interrupted += 100;
    let (count, each) = runs(&doc);
    assert_eq!(count, (before + 100).to_string());
    let down = (4110.0 / f64::from(before + 100)).floor() / 10.0;
    assert_eq!(each, format!("{down:.1} GB"));
}

#[test]
fn a_day_of_reused_passes_is_not_a_day_without_a_run() {
    let mut doc = story();
    for day in commands(&mut doc).targets.iter_mut().filter(|d| d.age == 0) {
        (day.runs, day.reused, day.write_bytes, day.write_unknown) = (0, 5, 0, 0);
    }
    let screen = at(&doc, "5 t t", WIDE);
    assert!(screen.contains("every pass was reused "), "{screen}");
    assert!(screen.contains("every pass was reused, so nothing was written"));
    assert!(!screen.contains("no run in this time"), "{screen}");
}

/// The story, when fastgate began to count at 00:17 today.
fn first_day() -> Status {
    let mut doc = story();
    let began = disk(&mut doc).days[0].since_ms + 17 * 60_000;
    disk(&mut doc).days.truncate(1);
    let c = commands(&mut doc);
    c.oldest_ms = Some(began);
    c.targets.retain(|d| d.age == 0);
    c.days.retain(|d| d.age == 0);
    doc
}

#[test]
fn the_first_day_is_not_called_a_whole_one() {
    let screen = at(&first_day(), "5", WIDE);
    assert!(screen.contains("╭ 1 day, fastgate "), "{screen}");
    assert!(screen.contains("counted since 00:17"), "{screen}");
    assert!(!screen.contains("the whole day"), "{screen}");
    let today = at(&first_day(), "5 t t", WIDE);
    assert!(today.contains("not counted yet"), "{today}");
    let story = at(&story(), "5 t t", WIDE);
    assert!(story.contains("╭ Yesterday, fastgate ") && story.contains("the whole day"));
}

#[test]
fn the_key_numbers_name_the_chosen_project() {
    let screen = at(&story(), "5 p harbor enter", WIDE);
    assert!(screen.contains("╭ Today, harbor "), "{screen}");
    assert!(screen.contains("╭ 7 days, harbor "), "{screen}");
    assert!(!screen.contains("╭ Today, fastgate "), "{screen}");
    assert!(screen.contains("╭ All folders "), "{screen}");
}

#[test]
fn a_run_before_the_first_count_of_the_disk_ends_the_share() {
    let shared = |ran_at: i64| {
        let mut doc = story();
        let first = disk(&mut doc).days.last_mut().expect("the first day");
        first.since_ms += 9 * HOUR;
        let began = first.since_ms;
        let mut run = commands(&mut doc).runs[0].clone();
        run.started_ms = began + ran_at;
        commands(&mut doc).runs.push(run.clone());
        // The list reaches back to the day before.
        run.started_ms = began - 20 * HOUR;
        commands(&mut doc).runs.push(run);
        let screen = at(&doc, "5", WIDE);
        numbers(&screen, "everything else")[1] != "unknown"
    };
    assert!(shared(HOUR), "it ran after the disk was first counted");
    assert!(!shared(-2_000), "it counted the disk first at its end");
    assert!(!shared(-HOUR), "its bytes are not in the disk's");
}

/// The story with writes that are ten thousand times smaller.
pub(super) fn small() -> Status {
    let mut doc = story();
    let targets = commands(&mut doc).targets.iter_mut();
    targets.for_each(|d| d.write_bytes /= 10_000);
    doc
}

/// Hundreds of targets and build folders.
#[test]
fn a_very_large_machine_fits() {
    let mut doc = busy();
    let projects: Vec<String> = commands(&mut doc)
        .days
        .iter()
        .map(|d| d.project.clone())
        .collect();
    let folders = (0..420).map(|n: usize| WorktreeBuild {
        project: Some(projects[n % 14].clone()),
        worktree: format!("/home/dev/projects/p{}/.worktrees/slot-{n}", n % 14).into(),
        bytes: (!n.is_multiple_of(9)).then_some(n as u64 * 700_000_000),
    });
    builds(&mut doc).worktrees = folders.collect();
    fits(&doc, "5");
    fits(&doc, "5 end");
    let screen = at(&doc, "5", WIDE);
    assert!(screen.contains("unused for"), "{screen}");
}

#[test]
fn the_free_room_is_that_of_the_folder_in_view() {
    let mut doc = story();
    let folder = disks(&mut doc).folders.iter_mut();
    let folder = folder.filter(|f| f.what == "folder");
    folder.for_each(|f| f.free = Some(77_000_000_000));
    let screen = at(&doc, "5", WIDE);
    assert!(screen.contains("! 77 GB free"), "{screen}");
    let two = at(&sample(), "5", WIDE);
    assert!(two.contains("room unknown"), "{two}");
}
