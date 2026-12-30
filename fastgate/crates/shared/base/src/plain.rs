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

/// Remove only complete ANSI SGR sequences. A machine report needs its exact whitespace,
/// record order and escapes. Leave an uncoloured buffer in place.
pub fn strip_colours(text: &mut String) {
    let mut plain = String::new();
    let mut start = 0;
    for (at, _) in text.match_indices("\x1b[") {
        let rest =
            text[at + 2..].trim_start_matches(|c: char| c.is_ascii_digit() || c == ';' || c == ':');
        if let Some(after) = rest.strip_prefix('m') {
            plain.push_str(&text[start..at]);
            start = text.len() - after.len();
        }
    }
    if start != 0 {
        plain.push_str(&text[start..]);
        *text = plain;
    }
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

#[cfg(test)]
mod tests {
    use super::strip_colours;

    #[test]
    fn only_complete_colour_codes_leave_a_report() {
        let mut text =
            "\t\x1b[38;2;244;191;117;1mé.js\x1b[0m\r\n\x1b[1m\x1b[38:5:8m中\x1b[m\r\x1b[2K\x1b[31"
                .to_owned();
        strip_colours(&mut text);
        assert_eq!(text, "\té.js\r\n中\r\x1b[2K\x1b[31");
    }

    #[test]
    fn escaped_json_is_untouched_in_its_original_buffer() {
        let json = r##"{"message":"\u001b[31mhello\u001b[0m","path":"#x1B[0m"}"##;
        let mut text = json.to_owned();
        let buffer = text.as_ptr();
        strip_colours(&mut text);
        assert_eq!(text, json);
        assert_eq!(text.as_ptr(), buffer);
    }
}
