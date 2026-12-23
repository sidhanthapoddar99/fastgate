//! The projects on Global: what the view removes is what `fastgate projects remove` removes.

use super::*;
use crate::common::{code, stdout};

fn listed(sample: &Sample) -> Vec<String> {
    let out = sample.run(&["projects", "--json"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("a document");
    let all = doc["projects"].as_array().expect("rows");
    let id = |row: &serde_json::Value| row["project"].as_str().expect("an ID").to_owned();
    all.iter().map(id).collect()
}

/// What a person sees now. The view writes only the cells that changed, so its bytes alone do not
/// hold the words of a screen.
fn screen(view: &View) -> String {
    static PART: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\x1b\[([0-9;?]*)([A-Za-z])|([^\x1b])").unwrap());
    let mut cells = vec![vec![' '; 120]; 40];
    let (mut row, mut column) = (0, 0);
    for part in PART.captures_iter(&view.text()) {
        if let Some(shown) = part.get(3) {
            if let Some(cell) = cells.get_mut(row).and_then(|row| row.get_mut(column)) {
                *cell = shown.as_str().chars().next().expect("a character");
            }
            column += 1;
        } else if &part[2] == "H" {
            let mut to = part[1].split(';').map(|n| n.parse().unwrap_or(1));
            row = to.next().unwrap_or(1) - 1;
            column = to.next().unwrap_or(1) - 1;
        }
    }
    let lines: Vec<String> = cells.into_iter().map(String::from_iter).collect();
    lines.join("\n")
}

pub(super) fn shows(view: &View, what: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while !screen(view).contains(what) {
        assert!(Instant::now() < end, "no {what}:\n{}", screen(view));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_view_removes_a_chosen_project_after_a_yes_and_leaves_the_others() {
    in_session(|| {
        let sample = last_page::sample();
        for project in ["shop", "trial"] {
            let id = fastgate_store::ProjectId::explicit(project).expect("an ID");
            let home = sample.home.path().join("fastgate");
            let folder = home.join("logs").join(id.folder_name());
            std::fs::create_dir_all(&folder).expect("mkdir");
            std::fs::write(folder.join(".project-id"), format!("{project}\n")).expect("claim");
        }
        assert_eq!(listed(&sample), ["shop", "trial"]);
        let view = last_page::ready(&sample, &["tui"]);
        view.press("9\r");
        shows(&view, "Global   What");
        // Only the row of the project has this word.
        view.press("/trial\r");
        shows(&view, "[ ]  trial");
        view.press(" ");
        shows(&view, "[x]  trial");
        view.press("X");
        shows(&view, "Remove 1 project?");
        shows(&view, "0 rows of the history");
        assert_eq!(listed(&sample), ["shop", "trial"], "nothing went yet");
        view.press("\x1b[B\r");
        shows(&view, "Removed 1 project: ");
        assert_eq!(listed(&sample), ["shop"]);
    });
}
