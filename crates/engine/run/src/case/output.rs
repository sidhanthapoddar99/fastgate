//! Prefix capture for a case whose producer streams its own output.

#[derive(Default)]
/// The first `LIMIT` bytes of a case's streamed output, and how many bytes were dropped after them.
pub struct Output<const LIMIT: usize> {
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

    pub fn finish(self) -> (String, usize) {
        (self.text, self.dropped)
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
        assert_eq!(output.finish(), ("abc".to_owned(), 3));
    }
}
