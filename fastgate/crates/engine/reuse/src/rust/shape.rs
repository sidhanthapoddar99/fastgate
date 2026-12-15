//! The shape of a Rust source file: what a build without `cfg(test)` makes of it. That is every
//! byte outside its top-level `#[cfg(test)] mod name { … }` blocks, and, for each block that code
//! follows, how many lines it spans and where its last line ends, because that decides the line and
//! column of the code after it. Two texts of one file with the same shape compile to the same
//! library, so a program that only links the file is the same program.
//!
//! Only the one form is stripped. A `#[cfg(test)]` that is not the item's first attribute, a test
//! block inside another item or a macro, `cfg(any(test, …))` and every other shape stay in, so an
//! edit there changes the shape.

use super::lexer::{Kind, Token, tokens};
use sha2::{Digest, Sha256};

/// Bumped whenever the rule changes, so a shape taken by an older rule never equals a new one.
const RULE: &[u8] = b"fastgate rust shape v1";

/// One stripped block: its byte span, the newlines inside it and its last line's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// The digest of `source`'s shape, or `None` when the text does not lex or its brackets do not
/// pair, so nothing can be proved about it.
pub fn digest(source: &str) -> Option<[u8; 32]> {
    let blocks = test_blocks(source)?;
    let mut hash = Sha256::new();
    hash.update(RULE);
    hash.update((blocks.len() as u64).to_le_bytes());
    let mut from = 0;
    for block in &blocks {
        segment(&mut hash, &source[from..block.start]);
        if !source[block.end..].trim().is_empty() {
            let text = &source[block.start..block.end];
            let last = &text[text.rfind('\n').map_or(0, |at| at + 1)..];
            hash.update([1]);
            hash.update((text.matches('\n').count() as u64).to_le_bytes());
            hash.update((last.len() as u64).to_le_bytes());
            hash.update((last.chars().count() as u64).to_le_bytes());
        } else {
            hash.update([0]);
        }
        from = block.end;
    }
    segment(&mut hash, &source[from..]);
    Some(hash.finalize().into())
}

fn segment(hash: &mut Sha256, text: &str) {
    hash.update((text.len() as u64).to_le_bytes());
    hash.update(text.as_bytes());
}

/// The top-level `#[cfg(test)] mod name { … }` blocks of `source`, in order, or `None` when it does
/// not lex or its brackets do not pair.
pub(crate) fn test_blocks(source: &str) -> Option<Vec<Block>> {
    let all = tokens(source)?;
    let code: Vec<Token> = all.into_iter().filter(Token::is_code).collect();
    let depths = depths(&code)?;
    let inner = inner_attribute_ends(source, &code, &depths);
    let mut blocks = Vec::new();
    let mut at = 0;
    while at < code.len() {
        let first = depths[at] == 0 && follows_an_item(source, &code, &inner, at);
        if let Some(end) = first
            .then(|| test_module(source, &code, &depths, at))
            .flatten()
        {
            blocks.push(Block {
                start: code[at].start,
                end: code[end].end,
            });
            at = end + 1;
        } else {
            at += 1;
        }
    }
    Some(blocks)
}

/// The bracket depth before each code token, or `None` when the brackets do not pair.
fn depths(code: &[Token]) -> Option<Vec<usize>> {
    let mut open = Vec::new();
    let mut found = Vec::with_capacity(code.len());
    for token in code {
        found.push(open.len());
        match token.kind {
            Kind::Punct(c @ ('{' | '(' | '[')) => open.push(c),
            Kind::Punct(c @ ('}' | ')' | ']')) => {
                let pair = match c {
                    '}' => '{',
                    ')' => '(',
                    _ => '[',
                };
                if open.pop() != Some(pair) {
                    return None;
                }
            }
            _ => {}
        }
    }
    open.is_empty().then_some(found)
}

/// The indices of the `]` that closes each top-level inner attribute `#![…]`.
fn inner_attribute_ends(source: &str, code: &[Token], depths: &[usize]) -> Vec<usize> {
    let mut ends = Vec::new();
    for at in 0..code.len().saturating_sub(2) {
        let opens = depths[at] == 0
            && is(source, &code[at], "#")
            && is(source, &code[at + 1], "!")
            && is(source, &code[at + 2], "[");
        if opens && let Some(end) = closing(code, depths, at + 2) {
            ends.push(end);
        }
    }
    ends
}

/// Whether the token at `at` starts a new item: nothing but comments comes before it, or the end of
/// an item or of an inner attribute does. An attribute before it would see the block's text.
fn follows_an_item(source: &str, code: &[Token], inner: &[usize], at: usize) -> bool {
    let Some(before) = at.checked_sub(1) else {
        return true;
    };
    let previous = &code[before];
    is(source, previous, ";") || is(source, previous, "}") || inner.contains(&before)
}

/// The index of the `}` that ends the test block starting at `at`, when one starts there.
fn test_module(source: &str, code: &[Token], depths: &[usize], at: usize) -> Option<usize> {
    let words = ["#", "[", "cfg", "(", "test", ")", "]"];
    let opener = code.get(at..at + words.len())?;
    if !opener.iter().zip(words).all(|(t, w)| is(source, t, w)) {
        return None;
    }
    let mut next = at + words.len();
    // Further outer attributes go with the item.
    while code.get(next).is_some_and(|t| is(source, t, "#"))
        && code.get(next + 1).is_some_and(|t| is(source, t, "["))
    {
        next = closing(code, depths, next + 1)? + 1;
    }
    if code.get(next).is_some_and(|t| is(source, t, "pub")) {
        next += 1;
        if code.get(next).is_some_and(|t| is(source, t, "(")) {
            next = closing(code, depths, next)? + 1;
        }
    }
    let shape = code.get(next..next + 3)?;
    let module =
        is(source, &shape[0], "mod") && shape[1].kind == Kind::Ident && is(source, &shape[2], "{");
    module.then(|| closing(code, depths, next + 2)).flatten()
}

/// The index of the bracket that closes the one at `open`: the first token after which the depth
/// is back to the depth before `open`.
fn closing(code: &[Token], depths: &[usize], open: usize) -> Option<usize> {
    let depth = depths[open];
    let after = |at: usize| depths.get(at + 1).copied().unwrap_or(0);
    (open + 1..code.len()).find(|&at| after(at) == depth)
}

fn is(source: &str, token: &Token, text: &str) -> bool {
    token.text(source) == text && !matches!(token.kind, Kind::Literal)
}

#[cfg(test)]
mod tests;
