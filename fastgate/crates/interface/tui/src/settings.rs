//! `tui.toml` in the home: the live view's own settings, today its colour theme. They stay out of
//! `fastgate.yaml` because every fastgate version on the machine reads that file and warns about a
//! key it does not know, while only a version with the view reads this one. A key this version does
//! not know is ignored, so a newer version can add one.
//!
//! This module reads and edits the file's text; the caller reads and writes the file, so the view
//! needs no store of its own. Each error is why the file cannot be used.

/// The longest settings file read. A longer one is an error, never cut, because a cut file could
/// parse into something it does not say.
pub const MAX_BYTES: usize = 64 * 1024;

/// The key that names the theme.
const THEME: &str = "theme";

/// The theme name the file's `bytes` save, as written, or `None` when none is saved.
pub fn saved_theme(bytes: Vec<u8>) -> Result<Option<String>, String> {
    match parse(bytes)?.get(THEME) {
        None => Ok(None),
        Some(item) => item
            .as_str()
            .map(|name| Some(name.to_owned()))
            .ok_or_else(|| "`theme` is not a string".to_owned()),
    }
}

/// The file's text with `name` saved as the theme. `bytes` is the file as it is, or `None` when there
/// is none; its comments and every other key are kept.
pub fn with_theme(bytes: Option<Vec<u8>>, name: &str) -> Result<String, String> {
    let mut doc = bytes.map(parse).transpose()?.unwrap_or_default();
    doc.insert(THEME, toml_edit::value(name));
    Ok(doc.to_string())
}

fn parse(bytes: Vec<u8>) -> Result<toml_edit::DocumentMut, String> {
    let text = String::from_utf8(bytes).map_err(|_| "it is not UTF-8".to_owned())?;
    text.parse()
        .map_err(|e: toml_edit::TomlError| format!("it does not parse: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_is_added_replaced_and_read_back_keeping_comments_and_other_keys() {
        let text = with_theme(None, "blue").expect("new");
        assert_eq!(text, "theme = \"blue\"\n");
        let mine = b"# mine\nlater-key = 3\ntheme = \"dark\"\n".to_vec();
        let text = with_theme(Some(mine), "green").expect("edited");
        assert_eq!(text, "# mine\nlater-key = 3\ntheme = \"green\"\n");
        assert_eq!(
            saved_theme(text.into_bytes()).expect("read").as_deref(),
            Some("green")
        );
        assert_eq!(
            saved_theme(b"later-key = 3\n".to_vec()).expect("read"),
            None
        );
    }

    #[test]
    fn text_that_is_not_utf8_does_not_parse_or_names_no_string_theme_is_unusable() {
        assert_eq!(
            saved_theme(vec![0xff]).expect_err("bytes"),
            "it is not UTF-8"
        );
        let broken = saved_theme(b"theme = [".to_vec()).expect_err("parse");
        assert!(broken.starts_with("it does not parse: "), "{broken}");
        assert!(with_theme(Some(b"theme = [".to_vec()), "blue").is_err());
        assert_eq!(
            saved_theme(b"theme = 3\n".to_vec()).expect_err("number"),
            "`theme` is not a string"
        );
    }
}
