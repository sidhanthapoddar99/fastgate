//! Lists of plain texts in a JavaScript, TypeScript or JSON file. No program is started, so a list
//! that is put together in the file stays unread.

/// One place where the file sets the key.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Found {
    /// The key of the nearest block around it that has one, or nothing.
    pub(super) inside: String,
    /// The texts of its list, or `None` when they are not all written out.
    pub(super) words: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A name, or a number.
    Word(String),
    Text(String),
    /// A text with a value in it, or a regular expression.
    Other,
    Mark(char),
}

/// Every place in `text` that sets `key`.
pub(super) fn find(text: &str, key: &str) -> Vec<Found> {
    find_in(&tokens(text), key)
}

/// Only a literal list in Jest's own settings. Another project, a changed
/// base folder or a spread can give the same list a different meaning.
pub(super) fn roots(text: &str) -> Option<Vec<String>> {
    if text.contains("...") {
        return None;
    }
    let tokens = tokens(text);
    if !find_in(&tokens, "projects").is_empty() || !find_in(&tokens, "rootDir").is_empty() {
        return None;
    }
    let mut found = find_in(&tokens, "roots");
    let root = found.pop()?;
    if !found.is_empty() || !matches!(root.inside.as_str(), "" | "exports" | "jest") {
        return None;
    }
    root.words
}

fn find_in(tokens: &[Token], key: &str) -> Vec<Found> {
    let mut found = Vec::new();
    let mut blocks: Vec<&str> = Vec::new();
    let mut named = "";
    for (at, token) in tokens.iter().enumerate() {
        let next = tokens.get(at + 1);
        match token {
            Token::Word(name) | Token::Text(name) => {
                let mut around = blocks.iter().rev().filter(|name| !name.is_empty());
                let inside = around.next().copied().unwrap_or_default();
                let sets = matches!(next, Some(Token::Mark(':' | '=')));
                let short = matches!(next, Some(Token::Mark(',' | '}')));
                if sets {
                    named = name;
                }
                if name == key && (sets || (short && matches!(token, Token::Word(_)))) {
                    found.push(Found {
                        inside: inside.to_owned(),
                        words: sets.then(|| words(&tokens[at + 2..])).flatten(),
                    });
                }
            }
            Token::Mark('{' | '[' | '(') => blocks.push(std::mem::take(&mut named)),
            Token::Mark('}' | ']' | ')') => {
                blocks.pop();
            }
            Token::Mark(',' | ';') => named = "",
            Token::Mark(_) | Token::Other => {}
        }
    }
    found
}

/// The texts at the start of `tokens`, one alone or a list, when nothing more is done with them.
fn words(tokens: &[Token]) -> Option<Vec<String>> {
    let (words, rest) = match tokens {
        [Token::Text(one), rest @ ..] => (vec![one.clone()], rest),
        [Token::Mark('['), rest @ ..] => {
            let end = rest.iter().position(|token| *token == Token::Mark(']'))?;
            let items = rest[..end].split(|token| *token == Token::Mark(','));
            let items = items
                .filter(|item| !item.is_empty())
                .map(|item| match item {
                    [Token::Text(one)] => Some(Some(one.clone())),
                    // The tool's own list, and the usual names count anyway.
                    [Token::Mark('.'), .., Token::Word(last)] if is_default(item, last) => {
                        Some(None)
                    }
                    _ => None,
                });
            let items: Option<Vec<_>> = items.collect();
            (items?.into_iter().flatten().collect(), &rest[end + 1..])
        }
        _ => return None,
    };
    let done = matches!(
        rest.first(),
        None | Some(Token::Mark(',' | '}' | ';' | ')'))
    );
    done.then_some(words)
}

/// `...configDefaults.include` or `...defaultInclude`.
fn is_default(item: &[Token], last: &str) -> bool {
    let names = |wanted: &str| item.contains(&Token::Word(wanted.to_owned()));
    last == "defaultInclude" || (last == "include" && names("configDefaults"))
}

fn tokens(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let after = &rest[first.len_utf8()..];
        rest = match first {
            '/' if after.starts_with('/') => after.split_once('\n').map_or("", |(_, rest)| rest),
            '/' if after.starts_with('*') => after.split_once("*/").map_or("", |(_, rest)| rest),
            '/' if starts_a_value(tokens.last()) => {
                tokens.push(Token::Other);
                expression(after)
            }
            '"' | '\'' | '`' => {
                let (token, rest) = quoted(after, first);
                tokens.push(token);
                rest
            }
            _ if is_word(first) => {
                let end = rest.find(|one| !is_word(one)).unwrap_or(rest.len());
                tokens.push(Token::Word(rest[..end].to_owned()));
                &rest[end..]
            }
            _ => {
                if !first.is_whitespace() {
                    tokens.push(Token::Mark(first));
                }
                after
            }
        };
    }
    tokens
}

fn is_word(one: char) -> bool {
    one.is_alphanumeric() || one == '_' || one == '$'
}

/// Whether a `/` after this token starts a regular expression, and does not divide.
fn starts_a_value(last: Option<&Token>) -> bool {
    match last {
        None => true,
        Some(Token::Mark(mark)) => !matches!(mark, ')' | ']' | '}'),
        Some(_) => false,
    }
}

/// What follows a regular expression, which ends on its line.
fn expression(text: &str) -> &str {
    let mut class = false;
    let mut escaped = false;
    for (at, one) in text.char_indices() {
        match one {
            '\n' => return &text[at..],
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => class = true,
            ']' => class = false,
            '/' if !class => return &text[at + 1..],
            _ => {}
        }
    }
    ""
}

/// The text up to the quote `end`, and what follows it.
fn quoted(text: &str, end: char) -> (Token, &str) {
    let mut made = String::new();
    let mut whole = true;
    let mut chars = text.char_indices();
    while let Some((at, one)) = chars.next() {
        match one {
            '\\' => made.extend(chars.next().map(|(_, one)| one)),
            _ if one == end => {
                let token = if whole {
                    Token::Text(made)
                } else {
                    Token::Other
                };
                return (token, &text[at + end.len_utf8()..]);
            }
            _ => {
                whole = whole && !(end == '`' && one == '$');
                made.push(one);
            }
        }
    }
    (Token::Other, "")
}
