//! Prefix capture for a case whose producer streams its own output.

#[derive(Default)]
pub(crate) struct Output<const LIMIT: usize> {
    text: String,
    dropped: usize,
}

impl<const LIMIT: usize> Output<LIMIT> {
    pub fn push(&mut self, text: &str) {
        let kept = if self.dropped == 0 {
            text.floor_char_boundary((LIMIT - self.text.len()).min(text.len()))
        } else {
            0
        };
        self.text.push_str(&text[..kept]);
        self.dropped = self.dropped.saturating_add(text.len() - kept);
    }

    pub fn line(&mut self, line: &str) {
        self.push(line);
        self.push("\n");
    }

    pub fn finish(mut self) -> String {
        if self.dropped != 0 {
            use std::fmt::Write as _;
            if !self.text.is_empty() && !self.text.ends_with('\n') {
                self.text.push('\n');
            }
            let _ = writeln!(self.text, "[capture limit: {} bytes dropped]", self.dropped);
        }
        self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_output_counts_a_split_character_and_later_text() {
        let mut output = Output::<4>::default();
        output.push("abcé");
        output.push("d");
        assert_eq!(output.finish(), "abc\n[capture limit: 3 bytes dropped]\n");
    }
}
