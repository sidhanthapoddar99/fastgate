use super::project;
use crate::list::Project;
use crate::{Choice, Chosen, Filter};
use fastgate_diag::codes::cli as code;

const SHOP: &str = "shop-4f2a9c01d7be";
const OTHER_SHOP: &str = "shop-000000000000";

fn names(chosen: &Chosen) -> Vec<&str> {
    chosen.go.iter().map(|one| one.project.as_str()).collect()
}

fn by_name(asked: &[&str], all: Vec<Project>) -> fastgate_diag::Result<Chosen> {
    Choice::Named(asked.iter().map(ToString::to_string).collect()).of(all)
}

#[test]
fn a_name_means_the_one_project_that_has_it() {
    let all = || [SHOP, "tool", "tool-front"].map(project).to_vec();
    assert_eq!(names(&by_name(&["shop"], all()).expect("one")), [SHOP]);
    assert_eq!(names(&by_name(&["tool"], all()).expect("one")), ["tool"]);
    let both = by_name(&["tool", SHOP, "shop"], all()).expect("two");
    assert_eq!(names(&both), [SHOP, "tool"]);
    let none = by_name(&["too"], all()).expect_err("none");
    assert_eq!(none.code.id, code::PROJECT_NOT_ONE.id);
}

#[test]
fn a_name_of_several_projects_is_refused_with_their_ids() {
    let all = || [SHOP, OTHER_SHOP].map(project).to_vec();
    let refused = by_name(&["shop"], all()).expect_err("two");
    assert_eq!(refused.code.id, code::PROJECT_NOT_ONE.id);
    let notes = refused.notes.join("\n");
    assert!(
        notes.contains(SHOP) && notes.contains(OTHER_SHOP),
        "{notes}"
    );
    assert_eq!(names(&by_name(&[SHOP], all()).expect("its ID")), [SHOP]);
}

/// The name of one project can be the start of another one's ID.
#[test]
fn a_whole_id_never_takes_another_project_with_it() {
    let all = ["shop", SHOP].map(project).to_vec();
    assert_eq!(names(&by_name(&["shop"], all).expect("one")), ["shop"]);
}

#[test]
fn an_active_project_is_refused_by_name_and_stays_by_filter() {
    let mut busy = project(SHOP);
    busy.active = Some("its run of web is alive".to_owned());
    busy.temporary = true;
    let mut idle = project("idle");
    idle.temporary = true;
    let all = || vec![busy.clone(), idle.clone()];
    let refused = by_name(&["idle", "shop"], all()).expect_err("active");
    assert_eq!(refused.code.id, code::PROJECT_ACTIVE.id);
    assert!(refused.cause.contains(SHOP), "{}", refused.cause);
    assert!(
        refused.cause.contains("its run of web"),
        "{}",
        refused.cause
    );
    let filter = Filter {
        temporary: true,
        ..Filter::default()
    };
    let chosen = Choice::Filter(filter).of(all()).expect("chosen");
    assert_eq!(names(&chosen), ["idle"]);
    assert_eq!(chosen.stay[0].project, SHOP);
    assert_eq!(chosen.stay[0].why, "its run of web is alive");
}

#[test]
fn a_project_has_to_fit_every_filter() {
    let one = |id: &str, temporary, folder_gone, last_use_ms| Project {
        temporary,
        folder_gone,
        last_use_ms,
        ..project(id)
    };
    let all = [
        one("old", true, true, Some(10)),
        one("new", true, true, Some(90)),
        one("there", true, false, Some(10)),
        one("real", false, true, Some(10)),
        one("unknown", true, true, None),
    ];
    let chosen = |temporary, gone, unused_since_ms| {
        let filter = Filter {
            temporary,
            gone,
            unused_since_ms,
        };
        Choice::Filter(filter).of(all.to_vec()).expect("chosen")
    };
    let every = chosen(true, true, Some(50));
    assert_eq!(names(&every), ["old"]);
    assert_eq!(every.stay[0].project, "unknown", "nobody knows its age");
    assert_eq!(
        names(&chosen(true, false, None)),
        ["old", "new", "there", "unknown"]
    );
    assert_eq!(
        names(&chosen(false, true, None)),
        ["old", "new", "real", "unknown"]
    );
    assert_eq!(
        names(&chosen(false, false, Some(50))),
        ["old", "there", "real"]
    );
}

/// A run that began and ended between the preview and the yes left things that nobody saw.
#[test]
fn one_that_ran_again_after_its_preview_stays() {
    let mut again = project("again");
    let mut first = project("first");
    first.last_run_ms = None;
    let shown =
        [&again, &project("idle"), &first].map(|one| (one.project.clone(), one.last_run_ms));
    again.last_run_ms = Some(101);
    first.last_run_ms = Some(101);
    let choice = Choice::Shown(shown.into_iter().collect());
    let all = vec![again, project("idle"), first, project("other")];
    let chosen = choice.of(all).expect("a choice");
    assert_eq!(names(&chosen), ["idle"]);
    let why = "it ran again after the preview";
    let stay = chosen.stay.iter().map(|kept| (&*kept.project, &*kept.why));
    assert_eq!(stay.collect::<Vec<_>>(), [("again", why), ("first", why)]);
}

/// Between a list on a screen and the yes of a person, a run can begin and a project can go. The
/// others still go.
#[test]
fn one_chosen_from_a_list_stays_when_it_runs_or_is_gone_by_now() {
    let mut busy = project("busy");
    busy.active = Some("its run of web is alive".to_owned());
    let all = vec![busy, project("idle"), project("other")];
    let ids = ["busy", "idle", "went"].map(str::to_owned).to_vec();
    let chosen = Choice::Listed(ids).of(all).expect("a choice");
    assert_eq!(names(&chosen), ["idle"]);
    let stay: Vec<(&str, &str)> = chosen
        .stay
        .iter()
        .map(|kept| (kept.project.as_str(), kept.why.as_str()))
        .collect();
    assert_eq!(
        stay,
        [
            ("busy", "its run of web is alive"),
            ("went", "fastgate keeps nothing of it any more"),
        ]
    );
}
