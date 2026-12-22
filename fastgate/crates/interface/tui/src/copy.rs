//! The copied command: its text with the right folder in front, and the escape code that hands it
//! to the terminal's clipboard. The terminal never answers, so nothing here says it was copied.

use crate::fmt;
use crate::pages::Copied;
use std::path::Path;

/// The command that lists a target's slowest tests, and what it does.
pub(crate) fn slowest(target: &str) -> String {
    format!("fastgate times --slowest 20 -- {}", quote(target))
}
pub(crate) const SLOWEST: &str = "Lists its slowest tests, with how each one's time changed.";

/// Longer texts are not sent: no command is this long, and some terminals stop reading.
const LONGEST: usize = 8 * 1024;

/// How this terminal takes a copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Takes {
    /// It may, and it never says.
    Maybe,
    /// The same inside tmux, which passes it on only when told to.
    Tmux,
    /// It has no clipboard.
    Never,
}

impl Takes {
    /// Of the terminal this program runs in.
    pub(crate) fn detect() -> Self {
        let tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
        Self::of(fastgate_base::env::display_term().0, tmux)
    }

    pub(crate) fn of(term: &str, tmux: bool) -> Self {
        match term {
            _ if crate::theme::is_console(term) => Self::Never,
            _ if tmux => Self::Tmux,
            _ => Self::Maybe,
        }
    }
}

/// Why this text is not sent, or `None` when it can be.
pub(crate) fn refused(text: &str) -> Option<String> {
    if text.chars().any(char::is_control) {
        return Some("This command has a hidden character, so it is not copied.".into());
    }
    (text.len() > LONGEST).then(|| {
        format!(
            "This command is {} characters long, so it is not copied.",
            fmt::number(text.len() as u64)
        )
    })
}

/// The text to send and what to say beside it, or why nothing is sent. `here` is the folder in
/// view: a command for another worktree gets its `cd`, because in the wrong one it would give a
/// wrong answer that looks right.
pub(crate) fn ready(copied: Copied, here: &Path) -> Result<(String, Option<String>), String> {
    let (text, folder, note) = match copied {
        Copied::Text { text, folder, note } => (text, folder, note),
        Copied::Nothing(why) => return Err(why),
    };
    let there = folder.filter(|f| !same_worktree(f, here));
    let (text, note) = match there.as_deref().map(Path::to_string_lossy) {
        None => (text, note),
        Some(there) => match in_folder(&text, &there) {
            Some(whole) => (whole, note),
            None => (text, Some(format!("Run it in {there}."))),
        },
    };
    match refused(&text) {
        Some(why) => Err(why),
        None => Ok((text, note)),
    }
}

/// Whether `here` lies in this worktree, and not in another one that is kept inside it.
pub(crate) fn same_worktree(worktree: &Path, here: &Path) -> bool {
    here.strip_prefix(worktree)
        .is_ok_and(|rest| rest.components().all(|c| c.as_os_str() != ".worktrees"))
}

/// The bytes that ask a terminal to put `text` on the clipboard.
pub(crate) fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x1b\\", base64(text.as_bytes()))
}

fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4 {
            let sign = SIGNS[(bits >> (18 - 6 * i) & 63) as usize];
            out.push(if i <= chunk.len() {
                char::from(sign)
            } else {
                '='
            });
        }
    }
    out
}

/// One argument as a shell reads it back: bare when it is harmless, else in single quotes.
pub(crate) fn quote(arg: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "/._-~+@:=,%".contains(c);
    if !arg.is_empty() && !arg.starts_with(['~', '=']) && arg.chars().all(safe) {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// `cd <folder> && <command>`. `None` when the folder's name cannot stand in a command that is
/// safe to paste.
pub(crate) fn in_folder(command: &str, folder: &str) -> Option<String> {
    if folder.chars().any(|c| c == '\'' || c.is_control()) {
        return None;
    }
    let safe = |c: char| c.is_alphanumeric() || "/._-~+@".contains(c);
    let folder = if folder.chars().all(safe) {
        folder.to_owned()
    } else {
        format!("'{folder}'")
    };
    Some(format!("cd {folder} && {command}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_ending_of_the_code_is_right() {
        let read = [
            ("", ""),
            ("a", "YQ=="),
            ("ab", "YWI="),
            ("abc", "YWJj"),
            ("abcd", "YWJjZA=="),
            ("é✓", "w6ninJM="),
        ];
        for (text, code) in read {
            assert_eq!(osc52(text), format!("\x1b]52;c;{code}\x1b\\"), "{text:?}");
        }
    }

    #[test]
    fn a_hidden_character_or_a_very_long_text_is_refused_with_a_reason() {
        assert!(refused("fastgate gate").is_none());
        for bad in ["a\nb", "a\x1b[2Jb", "a\u{7f}"] {
            assert!(
                refused(bad).unwrap().contains("hidden character"),
                "{bad:?}"
            );
        }
        assert!(refused(&"x".repeat(8 * 1024)).is_none());
        assert!(
            refused(&"x".repeat(8 * 1024 + 1))
                .unwrap()
                .contains("8,193")
        );
    }

    #[test]
    fn a_folder_is_quoted_for_a_space_and_left_out_for_a_quote() {
        let there = |folder| in_folder("fastgate gate", folder);
        assert_eq!(
            there("/work/a-b/.worktrees/slot-2").unwrap(),
            "cd /work/a-b/.worktrees/slot-2 && fastgate gate"
        );
        assert_eq!(
            there("/work/my $HOME").unwrap(),
            "cd '/work/my $HOME' && fastgate gate"
        );
        assert_eq!(there("/work/it's"), None);
        assert_eq!(there("/work/a\nb"), None);
    }

    #[test]
    fn a_command_for_another_worktree_says_where_it_runs() {
        let sent = |folder: Option<&str>, here: &str| {
            let copied = Copied::Text {
                text: "fastgate run api".into(),
                folder: folder.map(Into::into),
                note: None,
            };
            ready(copied, Path::new(here)).unwrap()
        };
        let main = Some("/work/harbor");
        let slot = Some("/work/harbor/.worktrees/slot-2");
        let bare = ("fastgate run api".to_owned(), None);
        assert_eq!(sent(None, "/elsewhere"), bare);
        assert_eq!(sent(main, "/work/harbor/apps"), bare);
        assert_eq!(sent(slot, "/work/harbor/.worktrees/slot-2"), bare);
        assert_eq!(
            sent(main, "/work/harbor/.worktrees/slot-2").0,
            "cd /work/harbor && fastgate run api",
            "a slot lies inside the main checkout and is not it"
        );
        let (text, note) = sent(Some("/work/it's"), "/elsewhere");
        assert_eq!(text, "fastgate run api");
        assert_eq!(note.as_deref(), Some("Run it in /work/it's."));
    }

    #[test]
    fn an_argument_reads_back_as_itself() {
        assert_eq!(quote("--case=a::b"), "--case=a::b");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote("~x"), "'~x'");
        assert_eq!(quote(""), "''");
    }

    #[test]
    fn a_console_without_a_clipboard_is_known() {
        assert_eq!(Takes::of("linux", true), Takes::Never);
        assert_eq!(Takes::of("dumb", false), Takes::Never);
        assert_eq!(Takes::of("xterm-256color", true), Takes::Tmux);
        assert_eq!(Takes::of("xterm-256color", false), Takes::Maybe);
    }
}
