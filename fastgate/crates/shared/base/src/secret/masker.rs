//! Secrets hidden in text that arrives in pieces, such as the output of a command while it runs.

use std::io::{self, ErrorKind, Read, Write};

/// What becomes of one byte of the text. Where two views of a text differ over a byte, the greater
/// one holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fate {
    /// It is in no secret.
    Shown,
    /// A secret starts here, outside every earlier one: the mark stands in its place.
    Marked,
    /// It is in a secret that started earlier, so nothing stands in its place.
    Hidden,
}

/// Hides every secret in a text, and says the same of each byte wherever the text was cut. Secrets
/// that overlap are hidden in full under one mark. Only the end of the text so far that could be
/// the start of a secret waits for more.
#[derive(Debug)]
pub struct Masker {
    /// Longest first, and none is empty.
    secrets: Vec<Vec<u8>>,
    /// Whether a secret starts with this byte. Most bytes start none, so none is searched for there.
    starts: [bool; 256],
    mark: &'static str,
    /// The bytes that wait.
    held: Vec<u8>,
    /// How many of the held bytes are in a secret that started before them.
    covered: usize,
}

impl Masker {
    /// Hides `secrets`, given in any order, and puts `mark` where they stood.
    pub fn new(secrets: impl IntoIterator<Item = impl Into<Vec<u8>>>, mark: &'static str) -> Self {
        let mut secrets: Vec<Vec<u8>> = secrets.into_iter().map(Into::into).collect();
        secrets.retain(|secret| !secret.is_empty());
        secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        let mut starts = [false; 256];
        for secret in &secrets {
            starts[usize::from(secret[0])] = true;
        }
        Self {
            secrets,
            starts,
            mark,
            held: Vec::new(),
            covered: 0,
        }
    }

    /// Takes the next piece of the text and gives each byte decided by now, in order.
    pub fn decide(&mut self, piece: &[u8]) -> Vec<(u8, Fate)> {
        self.held.extend_from_slice(piece);
        let (end, longest) = (self.held.len(), self.secrets.first().map_or(0, Vec::len));
        let could_start = |at: &usize| {
            let tail = &self.held[*at..];
            let mut longer = self.secrets.iter().take_while(|s| s.len() > tail.len());
            self.starts[usize::from(tail[0])] && longer.any(|secret| secret.starts_with(tail))
        };
        let waits = ((end + 1).saturating_sub(longest)..end).find(could_start);
        self.settle(waits.unwrap_or(end))
    }

    /// The text has ended: gives the bytes that waited.
    pub fn rest(&mut self) -> Vec<(u8, Fate)> {
        self.settle(self.held.len())
    }

    /// Decides the first `ready` held bytes.
    fn settle(&mut self, ready: usize) -> Vec<(u8, Fate)> {
        let mut decided = Vec::with_capacity(ready);
        for at in 0..ready {
            let tail = &self.held[at..];
            let mut secrets = self.secrets.iter();
            let secret = self.starts[usize::from(tail[0])]
                .then(|| secrets.find(|secret| tail.starts_with(secret)))
                .flatten();
            let fate = match secret {
                _ if at < self.covered => Fate::Hidden,
                Some(_) => Fate::Marked,
                None => Fate::Shown,
            };
            decided.push((tail[0], fate));
            let end = secret.map_or(0, |secret| at + secret.len());
            self.covered = self.covered.max(end);
        }
        self.held.drain(..ready);
        self.covered = self.covered.saturating_sub(ready);
        decided
    }

    /// Writes these decided bytes, with the mark in place of the secrets among them.
    pub fn write(&self, decided: &[(u8, Fate)], out: &mut impl Write) -> io::Result<()> {
        let mut text = Vec::with_capacity(decided.len());
        for (byte, fate) in decided {
            match fate {
                Fate::Shown => text.push(*byte),
                Fate::Marked => text.extend_from_slice(self.mark.as_bytes()),
                Fate::Hidden => {}
            }
        }
        out.write_all(&text)
    }

    /// Takes the next piece of the text and writes what is decided by now.
    pub fn push(&mut self, piece: &[u8], out: &mut impl Write) -> io::Result<()> {
        let decided = self.decide(piece);
        self.write(&decided, out)
    }

    /// The text has ended: writes what waited.
    pub fn finish(&mut self, out: &mut impl Write) -> io::Result<()> {
        let decided = self.rest();
        self.write(&decided, out)
    }

    /// Copies all of `from` to `to`, writing after each read.
    pub fn copy(mut self, mut from: impl Read, mut to: impl Write) -> io::Result<()> {
        let mut piece = vec![0; 64 * 1024];
        loop {
            match from.read(&mut piece) {
                Ok(0) => return self.finish(&mut to),
                Ok(size) => self.push(&piece[..size], &mut to)?,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Masker;

    /// The text of `pieces`, masked with `*`.
    fn masked(secrets: &[&str], pieces: &[&[u8]]) -> String {
        let mut masker = Masker::new(secrets.iter().copied(), "*");
        let mut out = Vec::new();
        for piece in pieces {
            masker.push(piece, &mut out).unwrap();
        }
        masker.finish(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// Asserts that `text` reads as `want` whole, in two pieces cut at each byte, and byte by byte.
    fn assert_masked(secrets: &[&str], text: &str, want: &str) {
        let text = text.as_bytes();
        for cut in 0..=text.len() {
            let (first, rest) = text.split_at(cut);
            let found = masked(secrets, &[first, rest]);
            assert_eq!(found, want, "{secrets:?} cut at {cut}");
        }
        let bytes: Vec<&[u8]> = text.chunks(1).collect();
        assert_eq!(masked(secrets, &bytes), want, "{secrets:?} byte by byte");
    }

    #[test]
    fn a_text_reads_the_same_wherever_it_was_cut() {
        let rows: [(&[&str], &str, &str); 9] = [
            // Two that overlap, and one that overlaps itself.
            (&["abcdef", "defghi"], "x abcdefghi y", "x * y"),
            (&["abab"], "x ababab y", "x * y"),
            // One inside another, and one that begins another, which may still not follow.
            (&["cd", "abcdef"], "x abcdef cd y", "x * * y"),
            (&["abc", "abcdef"], "x abcdef abcde y", "x * *de y"),
            // One inside another that did not follow.
            (&["cd", "abcdef"], "x abcde y", "x ab*e y"),
            // Two that touch.
            (&["abc", "def"], "x abcdefabc y", "x *** y"),
            // At the very end, whole and cut short.
            (&["abc", "bcd"], "x abcd", "x *"),
            (&["abcdef"], "x abcde", "x abcde"),
            // An empty one hides nothing.
            (&["", "abc"], "x abc y", "x * y"),
        ];
        for (secrets, text, want) in rows {
            assert_masked(secrets, text, want);
        }
        assert_masked(&[], "x abc y", "x abc y");
        assert_masked(&[""], "x abc y", "x abc y");
        assert_masked(&["é€"], "x é€ é y", "x * é y");
    }

    /// Over every short text of two letters, exactly the bytes in no secret are shown.
    #[test]
    fn no_byte_of_a_secret_is_shown_and_every_other_byte_is() {
        let lists: [&[&str]; 6] = [
            &["ab", "ba"],
            &["aa"],
            &["aba", "b"],
            &["abba", "bab", "ab"],
            &["aab", "aabba", "bb"],
            &["babab", "a"],
        ];
        for bits in 0..1_u32 << 9 {
            let letter = |at: u32| if bits >> at & 1 == 1 { 'a' } else { 'b' };
            let text: String = (0..9).map(letter).collect();
            for secrets in lists {
                let mut shown = vec![true; text.len()];
                for (at, _) in text.char_indices() {
                    for secret in secrets.iter().filter(|s| text[at..].starts_with(**s)) {
                        shown[at..at + secret.len()].fill(false);
                    }
                }
                let clear: String = (text.chars().zip(&shown))
                    .filter_map(|(letter, shown)| shown.then_some(letter))
                    .collect();
                let whole = masked(secrets, &[text.as_bytes()]);
                assert_eq!(whole.replace('*', ""), clear, "{text} {secrets:?}");
                assert_masked(secrets, &text, &whole);
            }
        }
    }

    #[test]
    fn only_a_tail_that_could_begin_a_secret_waits() {
        let mut masker = Masker::new(["c0ffee", "0ff1ce-and-a-long-rest"], "*");
        let mut written = |piece: &str| {
            let mut out = Vec::new();
            masker.push(piece.as_bytes(), &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };
        assert_eq!(written("line one\nc0f"), "line one\n");
        assert_eq!(written("x\n"), "c0fx\n");
        assert_eq!(written("a full line\n"), "a full line\n");
        // The longer one could still follow from the second byte.
        assert_eq!(written("c0ff"), "");
        assert_eq!(written("1"), "c");
        assert_eq!(written("!"), "0ff1!");
        assert_eq!(written("c0ffee"), "*");
    }
}
