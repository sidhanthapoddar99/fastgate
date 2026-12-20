//! Text that programs wrote, as a person would see it: without colour codes and control
//! characters, which would shift the columns, make a line read as another one or write to the
//! terminal that shows it.

/// How some test runners write the start of a colour code into a report that cannot hold it.
const SPELLED: &str = "#x1B[";

/// Whether `text` holds anything [`line`] would take out. Nearly every text is clean, so a caller
/// that cleans often asks this first.
pub fn needs_cleaning(text: &str) -> bool {
    text.contains(SPELLED) || text.chars().any(|c| c.is_control() || turns(c))
}

/// Marks that turn the direction of text can make a line read as another one.
fn turns(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Adds the line as a person would see it: without escape codes and control characters, a tab as
/// spaces, and of a line that was written over only what was left standing.
pub fn line(line: &str, out: &mut String) {
    let spelled = line.replace(SPELLED, "\u{1b}[");
    let last = spelled.split('\r').rfind(|part| !part.is_empty());
    let mut chars = last.unwrap_or("").chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => skip_code(&mut chars),
            '\t' => out.push_str("    "),
            c if turns(c) => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
}

/// Goes past one escape code, whose first sign was taken.
fn skip_code(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        // Ends with a letter or a sign such as `~`.
        Some('[') => {
            chars.find(|c| ('\u{40}'..='\u{7e}').contains(c));
        }
        // A title, a link or a copy: ends with a bell, or with an escape and a backslash.
        Some(']' | 'P' | '_' | '^' | 'X') => {
            while let Some(c) = chars.next() {
                if c == '\u{7}' {
                    return;
                }
                if c == '\u{1b}' {
                    chars.next_if_eq(&'\\');
                    return;
                }
            }
        }
        // Between these and the last sign stands one more.
        Some(' '..='/') => {
            chars.next();
        }
        _ => {}
    }
}
