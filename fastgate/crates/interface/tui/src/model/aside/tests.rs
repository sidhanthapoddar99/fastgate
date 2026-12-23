use super::*;
use crate::testing::story;

#[test]
fn rows_taken_out_go_back_to_their_places() {
    let mut rows = vec![1, 2, 3, 4, 5, 6];
    let taken = split(&mut rows, |n| n % 2 == 0);
    assert_eq!(rows, [1, 3, 5]);
    assert_eq!(taken, [(1, 2), (3, 4), (5, 6)]);
    join(&mut rows, taken);
    assert_eq!(rows, [1, 2, 3, 4, 5, 6]);
    let taken = split(&mut rows, |n| *n < 3);
    join(&mut rows, taken);
    assert_eq!(rows, [1, 2, 3, 4, 5, 6]);
}

/// Every part of the document that names a project outside the queue and the share: a new one that
/// is not taken out would show a hidden project.
#[test]
fn a_hidden_project_is_in_no_part_but_what_runs_now_and_comes_back_whole() {
    let whole = story();
    let harbor = crate::testing::HARBOR;
    let named = |doc: &Status| {
        let mut doc = doc.clone();
        let why = String::new;
        doc.queue = Part::None { why: why() };
        doc.share = Part::None { why: why() };
        let text = serde_json::to_string(&doc).expect("JSON");
        text.matches(harbor).count()
    };
    assert!(named(&whole) > 20, "the story has this project");
    for narrowed in [false, true] {
        let left = Left {
            narrowed,
            projects: [harbor.to_owned()].into(),
        };
        let mut doc = whole.clone();
        let aside = Aside::take(&mut doc, left.clone());
        assert_eq!(named(&doc), 0);
        assert!(aside.is_for(&left) && !aside.is_for(&Left::default()));
        assert_eq!(doc.queue, whole.queue);
        aside.give(&mut doc);
        assert_eq!(doc, whole);
    }
}
