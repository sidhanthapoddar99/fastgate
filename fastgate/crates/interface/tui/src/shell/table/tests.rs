use super::*;

fn section(title: Option<&str>, head: bool, pinned: bool) -> Section {
    Section {
        title: title.map(Into::into),
        head,
        pinned,
        columns: vec![Column::rest("What")],
    }
}

/// The plan as one sign per line: digits are rows, T a title, H a head, `_` a blank.
fn read(sections: &[Section], groups: &[usize], height: u16, at: usize, top: usize) -> String {
    let plan = plan(sections, groups, height, Some(at), top);
    assert!(plan.lines.len() <= usize::from(height));
    plan.lines
        .iter()
        .map(|p| match p {
            Piece::Blank => "_".into(),
            Piece::Title(_) => "T".into(),
            Piece::Head(_) => "H".into(),
            Piece::Row(row) => row.to_string(),
            Piece::More { below, above } => format!("({below},{above})"),
        })
        .collect()
}

#[test]
fn the_list_moves_only_as_far_as_the_selected_row_needs() {
    let one = [section(None, true, false)];
    let rows = [0; 8];
    assert_eq!(read(&one, &rows, 9, 0, 0), "H01234567");
    assert_eq!(read(&one, &rows, 6, 0, 0), "H0123(4,0)");
    assert_eq!(read(&one, &rows, 6, 3, 0), "H0123(4,0)");
    assert_eq!(read(&one, &rows, 6, 4, 0), "H1234(3,1)");
    assert_eq!(read(&one, &rows, 6, 2, 1), "H1234(3,1)", "it stays");
    assert_eq!(read(&one, &rows, 6, 7, 0), "H4567(0,4)");
    assert_eq!(read(&one, &rows, 6, 0, 4), "H0123(4,0)");
}

#[test]
fn rows_that_went_away_leave_no_hole_at_the_end() {
    let one = [section(None, true, false)];
    assert_eq!(read(&one, &[0; 6], 6, 5, 5), "H2345(0,2)");
    assert_eq!(read(&one, &[0; 3], 6, 2, 5), "H012");
}

#[test]
fn pinned_rows_stay_under_the_count_of_the_rest() {
    let two = [section(None, true, false), section(None, false, true)];
    let groups = [0, 0, 0, 0, 0, 0, 1, 1];
    assert_eq!(read(&two, &groups, 7, 0, 0), "H012(3,0)67");
    assert_eq!(read(&two, &groups, 7, 7, 0), "H012(3,0)67", "a pinned row");
    assert_eq!(read(&two, &groups, 7, 5, 0), "H345(0,3)67");
}

#[test]
fn each_section_has_its_title_and_a_head_never_stands_alone() {
    let two = [
        section(Some("a"), false, false),
        section(Some("b"), true, false),
    ];
    let groups = [0, 0, 1, 1, 1];
    assert_eq!(read(&two, &groups, 20, 0, 0), "T01_TH234");
    // Room for the second title and head, and not for a row under them.
    assert_eq!(read(&two, &groups, 7, 0, 0), "T01(3,0)");
    assert_eq!(read(&two, &groups, 7, 4, 0), "TH234(0,2)");
    // Only the second section has a row that matches.
    assert_eq!(read(&two, &[1], 20, 0, 0), "TH0");
}
