//! The one table of keys. The reader, the footer and the help all use it, so a key on the screen
//! always works and has one meaning.

use super::act::{Act, By, Edit};
use crate::pages::Page;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// What has the keys, as far as the table cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Where {
    /// The menu: the arrows go through the pages.
    Menu,
    Page,
    Opened,
    Help,
    /// A setting's own page.
    Setting,
    /// A text field: every letter and digit is text.
    Typing,
    /// The window is too small to show what a key would change.
    Small,
}

/// One entry: what the screen calls it, what it does in a few words, and the keys themselves.
pub(crate) struct Key {
    pub(crate) at: &'static [Where],
    pub(crate) name: &'static str,
    /// Empty for what the help leaves out.
    pub(crate) help: &'static str,
    pub(crate) binds: &'static [(KeyCode, Act)],
}

const fn key(
    at: &'static [Where],
    name: &'static str,
    help: &'static str,
    binds: &'static [(KeyCode, Act)],
) -> Key {
    Key {
        at,
        name,
        help,
        binds,
    }
}

use KeyCode::{BackTab, Char, Down, End, Enter, Esc, Home, Left, PageDown, PageUp, Right, Tab, Up};

const MENU: &[Where] = &[Where::Menu];
const PAGE: &[Where] = &[Where::Page];
const OPENED: &[Where] = &[Where::Opened];
const SETTING: &[Where] = &[Where::Setting];
const TYPING: &[Where] = &[Where::Typing];
const BOTH: &[Where] = &[Where::Page, Where::Opened];
const LISTS: &[Where] = &[Where::Page, Where::Opened, Where::Help];

const ROWS: &[(KeyCode, Act)] = &[
    (Up, Act::Move(By::Rows(-1))),
    (Down, Act::Move(By::Rows(1))),
    (Char('k'), Act::Move(By::Rows(-1))),
    (Char('j'), Act::Move(By::Rows(1))),
];

pub(crate) const TABLE: &[Key] = &[
    key(
        &[
            Where::Menu,
            Where::Page,
            Where::Opened,
            Where::Setting,
            Where::Help,
        ],
        "1 to 9",
        "go to a page",
        &[
            (Char('1'), Act::Page(Page::Now)),
            (Char('2'), Act::Page(Page::Runs)),
            (Char('3'), Act::Page(Page::Errors)),
            (Char('4'), Act::Page(Page::Speed)),
            (Char('5'), Act::Page(Page::Disk)),
            (Char('6'), Act::Page(Page::Activity)),
            (Char('7'), Act::Page(Page::Improve)),
            (Char('8'), Act::Page(Page::InForce)),
            (Char('9'), Act::Page(Page::Global)),
        ],
    ),
    key(
        MENU,
        "↑↓",
        "go through the pages, also j and k, Tab and Shift+Tab",
        &[
            (Down, Act::Turn(1)),
            (Up, Act::Turn(-1)),
            (Char('j'), Act::Turn(1)),
            (Char('k'), Act::Turn(-1)),
            (Tab, Act::Turn(1)),
            (BackTab, Act::Turn(-1)),
        ],
    ),
    key(
        MENU,
        "Enter",
        "go into the page, also →",
        &[
            (Enter, Act::Into),
            (Right, Act::Into),
            (Char('l'), Act::Into),
        ],
    ),
    key(
        OPENED,
        "Tab",
        "the next target, and Shift+Tab the one before",
        &[
            (Tab, Act::Target(1)),
            (Right, Act::Target(1)),
            (BackTab, Act::Target(-1)),
            (Left, Act::Target(-1)),
        ],
    ),
    key(PAGE, "↑↓", "select a row, also j and k", ROWS),
    key(OPENED, "↑↓", "move through the log, also j and k", ROWS),
    key(&[Where::Help, Where::Typing], "↑↓", "", ROWS),
    key(
        &[
            Where::Page,
            Where::Opened,
            Where::Help,
            Where::Typing,
            Where::Setting,
        ],
        "PgUp PgDn",
        "one screen up or down",
        &[
            (PageUp, Act::Move(By::Screens(-1))),
            (PageDown, Act::Move(By::Screens(1))),
        ],
    ),
    key(
        LISTS,
        "Home End",
        "the first or the last, also g and G",
        &[
            (Home, Act::Move(By::First)),
            (End, Act::Move(By::Last)),
            (Char('g'), Act::Move(By::First)),
            (Char('G'), Act::Move(By::Last)),
        ],
    ),
    key(
        PAGE,
        "J K",
        "scroll the details, also the wheel over them",
        &[(Char('J'), Act::Read(5)), (Char('K'), Act::Read(-5))],
    ),
    key(
        PAGE,
        "Enter",
        "open the selected row, if it has more to show",
        &[(Enter, Act::Enter)],
    ),
    key(OPENED, "Enter", "the log alone", &[(Enter, Act::Enter)]),
    key(
        SETTING,
        "↑↓",
        "a pop-up: pick an option, also j and k",
        &[
            (Down, Act::Move(By::Rows(1))),
            (Up, Act::Move(By::Rows(-1))),
            (Char('j'), Act::Move(By::Rows(1))),
            (Char('k'), Act::Move(By::Rows(-1))),
            (Home, Act::Move(By::First)),
            (End, Act::Move(By::Last)),
        ],
    ),
    key(
        SETTING,
        "←→",
        "the option beside it in a shared row; ← elsewhere closes, also h and l",
        &[
            (Left, Act::Side(-1)),
            (Right, Act::Side(1)),
            (Char('h'), Act::Side(-1)),
            (Char('l'), Act::Side(1)),
        ],
    ),
    key(
        SETTING,
        "Enter",
        "do or save what is picked, or edit the selected text",
        &[(Enter, Act::Enter)],
    ),
    key(
        SETTING,
        "s",
        "save the value the pop-up shows",
        &[(Char('s'), Act::Save)],
    ),
    key(
        SETTING,
        "a",
        "a list: add an item, and d deletes the selected one",
        &[(Char('a'), Act::Item(1)), (Char('d'), Act::Item(-1))],
    ),
    key(TYPING, "Enter", "", &[(Enter, Act::Keep)]),
    key(
        TYPING,
        "←→",
        "a setting's text: move the cursor, also Home and End",
        &[
            (Left, Act::Cursor(-1)),
            (Right, Act::Cursor(1)),
            (Home, Act::Cursor(i8::MIN)),
            (End, Act::Cursor(i8::MAX)),
        ],
    ),
    key(
        &[
            Where::Menu,
            Where::Page,
            Where::Opened,
            Where::Setting,
            Where::Help,
            Where::Typing,
        ],
        "Esc",
        "undo the last thing, else back to the menu. It never quits",
        &[(Esc, Act::Back)],
    ),
    key(
        OPENED,
        "f",
        "the next failure in the log, and F the one before",
        &[(Char('f'), Act::Failure(1)), (Char('F'), Act::Failure(-1))],
    ),
    key(PAGE, "/", "find in the table", &[(Char('/'), Act::Find)]),
    key(OPENED, "/", "search the log", &[(Char('/'), Act::Find)]),
    key(
        OPENED,
        "n",
        "the next match, and N the one before",
        &[(Char('n'), Act::Match(1)), (Char('N'), Act::Match(-1))],
    ),
    key(
        PAGE,
        "s",
        "sort by the next column, S the other way",
        &[(Char('s'), Act::Sort(1)), (Char('S'), Act::Sort(-1))],
    ),
    key(
        PAGE,
        "p",
        "one project, or all",
        &[(Char('p'), Act::Project)],
    ),
    key(
        PAGE,
        "t",
        "today, 7 days, 30 days, and on Activity and Analytics 92 days",
        &[(Char('t'), Act::Range)],
    ),
    key(
        PAGE,
        "n",
        "show or hide narrowed runs, those given --filter or --case",
        &[(Char('n'), Act::Narrowed)],
    ),
    key(
        PAGE,
        "P",
        "show or hide the projects in temporary folders",
        &[(Char('P'), Act::Temporary)],
    ),
    key(
        PAGE,
        "Tab",
        "Activity and Analytics: the next tab, and Shift+Tab the one before, also v and V",
        &[
            (Tab, Act::Tab(1)),
            (BackTab, Act::Tab(-1)),
            (Char('v'), Act::Tab(1)),
            (Char('V'), Act::Tab(-1)),
        ],
    ),
    key(
        PAGE,
        "x",
        "Improve: set the suggestion's status: in progress, fixed, dropped, open again",
        &[(Char('x'), Act::Mark)],
    ),
    key(
        PAGE,
        "d",
        "Global: take the recommended option of the row",
        &[(Char('d'), Act::Advice)],
    ),
    key(
        PAGE,
        "D",
        "Global: list every recommended option not taken, and take them all",
        &[(Char('D'), Act::AllAdvice)],
    ),
    key(
        &[Where::Page, Where::Setting],
        "f",
        "Global: turn on what the row says is off, here, with the command it names",
        &[(Char('f'), Act::TurnOn)],
    ),
    key(
        PAGE,
        "Space",
        "Global: choose the project of the row, or leave it out again",
        &[(Char(' '), Act::Choose)],
    ),
    key(
        PAGE,
        "a",
        "Global: choose every temporary project, or none of them",
        &[(Char('a'), Act::ChooseTemporary)],
    ),
    key(
        PAGE,
        "X",
        "Global: show what removing the chosen projects takes, and ask",
        &[(Char('X'), Act::RemoveProjects)],
    ),
    key(
        PAGE,
        "u",
        "Vulnerabilities: read the lists again from the internet",
        &[(Char('u'), Act::ReadLists)],
    ),
    key(
        PAGE,
        "m",
        "Activity: count runs, tests run, time or processor hours",
        &[(Char('m'), Act::Measure)],
    ),
    key(
        PAGE,
        "b",
        "Activity: colour the bars by who started them, by project or by result",
        &[(Char('b'), Act::Colour)],
    ),
    key(
        PAGE,
        "e",
        "Analytics: read an export from another machine, or this machine's runs",
        &[(Char('e'), Act::Source)],
    ),
    key(
        PAGE,
        "w",
        "Analytics: what Compare holds the runs against, the days before or another version",
        &[(Char('w'), Act::Against)],
    ),
    key(BOTH, "c", "copy the command", &[(Char('c'), Act::Copy)]),
    key(
        BOTH,
        "i",
        "copy the ID of the run, which `fastgate why --run` takes",
        &[(Char('i'), Act::CopyId)],
    ),
    key(
        PAGE,
        "o",
        "Errors: the cause's newest run, on the Runs page",
        &[(Char('o'), Act::OpenRun)],
    ),
    key(
        SETTING,
        "c",
        "a config file's box: copy its path",
        &[(Char('c'), Act::Copy)],
    ),
    key(
        &[Where::Menu, Where::Page, Where::Opened],
        "r",
        "read everything again",
        &[(Char('r'), Act::Refresh)],
    ),
    key(
        &[
            Where::Menu,
            Where::Page,
            Where::Opened,
            Where::Setting,
            Where::Help,
        ],
        "R",
        "restart now into the other fastgate installed in this one's place",
        &[(Char('R'), Act::Restart)],
    ),
    key(
        &[
            Where::Menu,
            Where::Page,
            Where::Opened,
            Where::Setting,
            Where::Help,
        ],
        "?",
        "this help",
        &[(Char('?'), Act::Explain)],
    ),
    key(
        &[
            Where::Menu,
            Where::Page,
            Where::Opened,
            Where::Setting,
            Where::Help,
            Where::Small,
        ],
        "q",
        "quit, also Ctrl+C. Ctrl+Z stops it until fg",
        &[(Char('q'), Act::Quit)],
    ),
];

/// What this key does here, or `None` when it does nothing.
pub(crate) fn act(at: Where, event: KeyEvent) -> Option<Act> {
    let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
    match event.code {
        Char('c') if ctrl => return Some(Act::Quit),
        Char('z') if ctrl && cfg!(unix) => return Some(Act::Stop),
        _ => {}
    }
    if at == Where::Typing
        && let Some(edit) = edit(event, ctrl)
    {
        return Some(Act::Type(edit));
    }
    // Shift stands in the sign itself. The others ask for something this view does not know.
    if ctrl || event.modifiers.contains(KeyModifiers::ALT) {
        return None;
    }
    TABLE
        .iter()
        .filter(|k| k.at.contains(&at))
        .flat_map(|k| k.binds)
        .find(|(code, _)| *code == event.code)
        .map(|(_, act)| *act)
}

fn edit(event: KeyEvent, ctrl: bool) -> Option<Edit> {
    match event.code {
        Char('w') if ctrl => Some(Edit::Word),
        Char('u') if ctrl => Some(Edit::All),
        Char(c) if !ctrl && !event.modifiers.contains(KeyModifiers::ALT) => Some(Edit::Add(c)),
        KeyCode::Backspace => Some(Edit::Back),
        _ => None,
    }
}

/// What the screen calls the key that does this here.
pub(crate) fn name(at: Where, act: Act) -> &'static str {
    TABLE
        .iter()
        .find(|k| k.at.contains(&at) && k.binds.iter().any(|(_, a)| *a == act))
        .map_or("", |k| k.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_key_means_two_things_in_one_place() {
        for at in [
            Where::Menu,
            Where::Page,
            Where::Opened,
            Where::Setting,
            Where::Help,
            Where::Typing,
        ] {
            let mut seen: Vec<KeyCode> = Vec::new();
            for (code, _) in TABLE
                .iter()
                .filter(|k| k.at.contains(&at))
                .flat_map(|k| k.binds)
            {
                assert!(!seen.contains(code), "{at:?}: {code:?}");
                seen.push(*code);
            }
        }
    }

    #[test]
    fn letters_digits_and_signs_are_text_in_a_field_and_ctrl_c_still_quits() {
        for c in ['1', 'q', '?', 'j', '/', 'S'] {
            let key = KeyEvent::new(Char(c), KeyModifiers::NONE);
            assert_eq!(act(Where::Typing, key), Some(Act::Type(Edit::Add(c))));
        }
        let quit = KeyEvent::new(Char('c'), KeyModifiers::CONTROL);
        for at in [Where::Page, Where::Typing, Where::Small, Where::Help] {
            assert_eq!(act(at, quit), Some(Act::Quit));
            let stop = KeyEvent::new(Char('z'), KeyModifiers::CONTROL);
            assert_eq!(act(at, stop), cfg!(unix).then_some(Act::Stop));
        }
        let word = KeyEvent::new(Char('w'), KeyModifiers::CONTROL);
        assert_eq!(act(Where::Typing, word), Some(Act::Type(Edit::Word)));
        assert_eq!(act(Where::Page, word), None);
    }
}
