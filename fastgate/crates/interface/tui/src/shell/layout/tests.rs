use super::boxes::window;
use super::thumb;

#[test]
fn the_list_moves_only_as_far_as_the_selected_row_needs() {
    // Ten rows in four lines: the first in view stays until the selection passes the last.
    assert_eq!(window(10, 4, 0, Some(3)), 0);
    assert_eq!(window(10, 4, 0, Some(4)), 1);
    assert_eq!(window(10, 4, 1, Some(2)), 1);
    // Up again only as far as the selection needs.
    assert_eq!(window(10, 4, 5, Some(4)), 4);
    assert_eq!(window(10, 4, 0, Some(9)), 6);
}

#[test]
fn rows_that_went_away_leave_no_hole_at_the_end() {
    // The list was scrolled to row 6, and then only 7 rows were left.
    assert_eq!(window(7, 4, 6, None), 3);
    assert_eq!(window(7, 4, 6, Some(6)), 3);
    // Rows that all fit start at the first.
    assert_eq!(window(3, 4, 2, Some(2)), 0);
    assert_eq!(window(0, 4, 2, None), 0);
}

#[test]
fn the_thumb_of_a_scroll_bar_reaches_both_ends() {
    // Forty lines in ten rows: a quarter of the bar.
    assert_eq!(thumb(40, (0, 30), 10), (2, 0));
    assert_eq!(thumb(40, (30, 30), 10), (2, 8));
    // However long the page is, one cell stays marked, and it stays inside the bar.
    assert_eq!(thumb(10_000, (9_990, 9_990), 10), (1, 9));
    assert_eq!(thumb(0, (0, 0), 0), (1, 0));
}
