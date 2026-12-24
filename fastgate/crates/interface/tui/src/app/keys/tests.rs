//! What a key means where.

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
