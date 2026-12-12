//! Low-level byte cursor for scanning TOML strings, arrays, whitespace, and `#` comments.

use std::ops::Range;

pub(super) struct Cursor<'a> {
    pub src: &'a str,
    bytes: &'a [u8],
    pub pos: usize,
}

impl<'a> Cursor<'a> {
    pub(super) fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    pub(super) fn eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    pub(super) fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    pub(super) fn starts_with(&self, pat: &[u8]) -> bool {
        self.bytes[self.pos..].starts_with(pat)
    }

    pub(super) fn advance_char(&mut self) {
        if let Some(ch) = self.src[self.pos..].chars().next() {
            self.pos += ch.len_utf8();
        }
    }

    pub(super) fn skip_hws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
    }

    pub(super) fn skip_to_next_line(&mut self) {
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'\n' {
                break;
            }
        }
    }

    pub(super) fn skip_ws_and_empty_lines(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => self.pos += 1,
                Some(b'#') => {
                    let _ = self.scan_comment();
                }
                _ => break,
            }
        }
    }

    pub(super) fn scan_comment(&mut self) -> Range<usize> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'\r' || b == b'\n' {
                break;
            }
            self.pos += 1;
        }
        start..self.pos
    }

    pub(super) fn skip_basic_or_multiline(&mut self) {
        if self.starts_with(b"\"\"\"") {
            self.pos += 3;
            while !self.eof() {
                if self.peek() == Some(b'\\') {
                    self.pos += 1;
                    if !self.eof() {
                        self.advance_char();
                    }
                    continue;
                }
                if self.starts_with(b"\"\"\"") {
                    let mut quotes = 0;
                    while self.peek() == Some(b'"') && quotes < 5 {
                        self.pos += 1;
                        quotes += 1;
                    }
                    return;
                }
                self.advance_char();
            }
        } else {
            self.skip_basic_single();
        }
    }

    pub(super) fn skip_basic_single(&mut self) {
        self.pos += 1; // opening '"'
        while !self.eof() {
            match self.peek() {
                Some(b'\\') => {
                    self.pos += 1;
                    if !self.eof() {
                        self.advance_char();
                    }
                }
                Some(b'"') => {
                    self.pos += 1;
                    return;
                }
                _ => self.advance_char(),
            }
        }
    }

    pub(super) fn skip_literal_or_multiline(&mut self) {
        if self.starts_with(b"'''") {
            self.pos += 3;
            while !self.eof() {
                if self.starts_with(b"'''") {
                    let mut quotes = 0;
                    while self.peek() == Some(b'\'') && quotes < 5 {
                        self.pos += 1;
                        quotes += 1;
                    }
                    return;
                }
                self.advance_char();
            }
        } else {
            self.skip_literal_single();
        }
    }

    pub(super) fn skip_literal_single(&mut self) {
        self.pos += 1; // opening '\''
        while !self.eof() {
            if self.peek() == Some(b'\'') {
                self.pos += 1;
                return;
            }
            self.advance_char();
        }
    }

    pub(super) fn skip_array(&mut self) {
        self.pos += 1; // '['
        let mut depth = 1usize;
        while !self.eof() && depth > 0 {
            match self.peek() {
                Some(b'#') => {
                    let _ = self.scan_comment();
                }
                Some(b'"') => self.skip_basic_or_multiline(),
                Some(b'\'') => self.skip_literal_or_multiline(),
                Some(b'[') => {
                    depth += 1;
                    self.pos += 1;
                }
                Some(b']') => {
                    depth -= 1;
                    self.pos += 1;
                }
                _ => self.advance_char(),
            }
        }
    }
}
