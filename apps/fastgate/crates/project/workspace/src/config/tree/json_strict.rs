//! The two rules of JSON's grammar the JSON parser does not hold: a string never holds a raw
//! control character, and outside strings only space, tab, line feed and carriage return
//! separate tokens. Every token outside a string is ASCII, so any other character there is an
//! error, such as a non-breaking space or a byte order mark.

/// The byte offset and the cause of the first character JSON does not allow, if there is one.
pub(super) fn first_fault(text: &str) -> Option<(usize, String)> {
    let (mut in_string, mut escaped) = (false, false);
    for (offset, c) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            } else if (c as u32) < 0x20 {
                return Some((
                    offset,
                    format!(
                        "a string holds a raw control character U+{:04X}; write it as an escape, such as \\n",
                        c as u32
                    ),
                ));
            }
        } else if c == '"' {
            in_string = true;
        } else if !c.is_ascii() || (c.is_ascii_control() && !matches!(c, '\t' | '\n' | '\r')) {
            return Some((
                offset,
                format!(
                    "U+{:04X} is not allowed between JSON tokens; only space, tab and line breaks are",
                    c as u32
                ),
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::first_fault;

    #[test]
    fn raw_controls_in_strings_and_odd_spaces_between_tokens_fail() {
        assert_eq!(first_fault("{\"a\": \"x\ny\"}").map(|f| f.0), Some(8));
        assert_eq!(first_fault("{\"a\":\u{a0}1}").map(|f| f.0), Some(5));
        assert_eq!(first_fault("\u{feff}{}").map(|f| f.0), Some(0));
        assert_eq!(
            first_fault("{\"a\": 1,\u{b}\"b\": 2}").map(|f| f.0),
            Some(8)
        );
    }

    #[test]
    fn valid_json_passes_with_any_text_in_strings() {
        assert_eq!(first_fault("{\r\n\t\"a\": \"é \u{a0} \\\" \\n\"\n}"), None);
    }
}
