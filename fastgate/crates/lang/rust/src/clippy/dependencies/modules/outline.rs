//! What a Rust file says of modules: its own inner attributes and its `mod` items, with their
//! attributes. Everything else in a file, most of its text, says nothing of which files belong to a
//! crate, so it is only split into tokens and never parsed. That takes a fifth of the time.

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use std::path::Path;

const MAX_SOURCE: usize = 8 * 1024 * 1024;

/// The outline of `file` as Rust text. `None` for a file that cannot be read, or that is no Rust.
pub(super) fn read(file: &Path) -> Option<String> {
    let text = fastgate_base::fs::regular::read(file, MAX_SOURCE).ok()??;
    #[cfg(test)]
    tests::note(file);
    of(std::str::from_utf8(&text).ok()?)
}

pub(super) fn parse(outline: &str) -> Option<syn::File> {
    syn::parse_file(outline).ok()
}

fn of(text: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let tokens = text.parse().ok().filter(|tokens| !is_script(text, tokens));
    let tokens = match tokens {
        Some(tokens) => tokens,
        // Only a script's first line, which names its program, may be no Rust.
        None if text.starts_with("#!") => text.split_once('\n')?.1.parse().ok()?,
        None => return None,
    };
    Some(modules(tokens).to_string())
}

/// Whether the file starts with a line for the system's program loader. An inner attribute starts
/// with the same two characters, and a bracket follows them.
fn is_script(text: &str, tokens: &TokenStream) -> bool {
    let third = tokens.clone().into_iter().nth(2);
    text.starts_with("#!") && !third.is_some_and(|token| is_group(&token, Delimiter::Bracket))
}

/// The inner attributes and the `mod` items directly in `body`. `mod` is a reserved word, and the
/// tokens in a bracket of any kind are one token here, so this word stands for nothing but a module.
fn modules(body: TokenStream) -> TokenStream {
    let mut kept = Vec::new();
    // The attributes and the visibility before the item that comes next.
    let mut before = Vec::new();
    let mut tokens = body.into_iter().peekable();
    while let Some(token) = tokens.next() {
        match &token {
            TokenTree::Punct(mark) if mark.as_char() == '#' => {
                let bang = tokens.next_if(|next| is_mark(next, '!'));
                let inner = bang.is_some();
                let attribute = [Some(token), bang, tokens.next()].into_iter().flatten();
                match inner {
                    true => kept.extend(attribute),
                    false => before.extend(attribute),
                }
            }
            // syn reads `unsafe mod` too, which rustc refuses only where the module is compiled.
            TokenTree::Ident(word) if word == "pub" || word == "unsafe" => {
                before.push(token);
                before.extend(tokens.next_if(|next| is_group(next, Delimiter::Parenthesis)));
            }
            TokenTree::Ident(word) if word == "mod" => {
                kept.append(&mut before);
                kept.push(token);
                kept.extend(tokens.next());
                kept.extend(tokens.next().map(|end| match end {
                    TokenTree::Group(body) => {
                        Group::new(body.delimiter(), modules(body.stream())).into()
                    }
                    end => end,
                }));
            }
            _ => before.clear(),
        }
    }
    kept.into_iter().collect()
}

fn is_mark(token: &TokenTree, mark: char) -> bool {
    matches!(token, TokenTree::Punct(found) if found.as_char() == mark)
}

fn is_group(token: &TokenTree, delimiter: Delimiter) -> bool {
    matches!(token, TokenTree::Group(found) if found.delimiter() == delimiter)
}

#[cfg(test)]
pub(in crate::clippy::dependencies) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use syn::{AttrStyle, Attribute, Expr, Item, Lit, Meta};

    /// How often each file was read, so a test can prove that a file is read once.
    static READS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

    pub(super) fn note(file: &Path) {
        *(READS.lock().unwrap().entry(file.to_owned())).or_default() += 1;
    }

    /// The reads of the files below `folder`.
    pub(in crate::clippy::dependencies) fn reads(folder: &Path) -> usize {
        let reads = READS.lock().unwrap();
        let below = reads.iter().filter(|(file, _)| file.starts_with(folder));
        below.map(|(_, count)| count).sum()
    }

    fn attribute(attr: &Attribute) -> String {
        let inner = matches!(attr.style, AttrStyle::Inner(_));
        let path = attr.path().segments.iter().map(|part| &part.ident);
        let path: Vec<_> = path.map(ToString::to_string).collect();
        let value = match &attr.meta {
            Meta::Path(_) => String::new(),
            Meta::List(list) => list.tokens.to_string(),
            Meta::NameValue(pair) => match &pair.value {
                Expr::Lit(value) => match &value.lit {
                    Lit::Str(text) => text.value(),
                    _ => "a literal".to_owned(),
                },
                _ => "an expression".to_owned(),
            },
        };
        format!("{inner} {path:?} {value}")
    }

    /// The modules among `items`, those in bodies included.
    fn named(items: &[Item], found: &mut Vec<String>) {
        for item in items {
            let Item::Mod(module) = item else { continue };
            found.extend(module.attrs.iter().map(attribute));
            found.push(format!("mod {} {}", module.ident, module.semi.is_some()));
            if let Some((_, body)) = &module.content {
                named(body, found);
                found.push("end".to_owned());
            }
        }
    }

    fn parsed(file: &syn::File) -> Vec<String> {
        let mut found = file.attrs.iter().map(attribute).collect();
        named(&file.items, &mut found);
        found
    }

    #[track_caller]
    fn agrees(name: &str, text: &str) {
        let outline = of(text).and_then(|outline| parse(&outline));
        let outline = outline.unwrap_or_else(|| panic!("{name} has no outline"));
        let full = syn::parse_file(text).unwrap_or_else(|why| panic!("{name}: {why}"));
        assert_eq!(parsed(&outline), parsed(&full), "{name}");
    }

    #[test]
    fn an_outline_names_the_modules_that_a_full_parse_names() {
        for text in [
            "",
            "#!/usr/bin/env run-cargo-script\nmod a;\n",
            "#!/bin/it's\nmod a;\n",
            "#! /* why */ [cfg(b)]\nmod a;\n",
            "\u{feff}#![allow(dead_code)]\nmod a;\n",
            "#[cfg(b)]\nunsafe mod a;\nunsafe fn c() {}\nmod r#mod;\n",
            "#![doc = \"mod no;\"]\n//! mod no;\n/// mod no;\nmod a;\n/* mod no; /* mod no; */ */\n",
            "fn a() { mod no; }\nstatic A: &str = r#\"mod no; \"mod no;\"#;\nconst C: char = '{';\nmod a;\n",
            "#[cfg(test)]\n#[path = \"b.rs\"]\npub(in crate::x) mod a;\n#[allow(x)]\nuse b::c;\nmod d;\n",
            "#[a]\npub struct S;\npub mod t { #![allow(x)]\n#[b] mod u; fn v() {} pub(super) mod w { mod r#type; } }\n",
            "macro_rules! m { () => { mod no; }; }\nm!(mod no;);\nm! { mod no; }\nimpl<'a> A<'a> for B where C: D<'a> {}\nmod a;\n",
            "extern \"C\" { fn a(); }\nconst A: fn() = || { mod no; };\nunion mod_x { a: u8 }\nmod a {}\n",
        ] {
            agrees(text, text);
        }
        assert!(of("fn broken( {\nmod below;\n").is_none(), "no Rust");
    }

    /// The same over every source of this workspace, or over the folders that `FG_OUTLINE_SOURCES`
    /// names.
    #[test]
    fn an_outline_agrees_with_a_full_parse_of_real_sources() {
        let named = std::env::var_os("FG_OUTLINE_SOURCES");
        let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut folders =
            named.map_or_else(|| vec![own], |all| std::env::split_paths(&all).collect());
        let mut compared = 0;
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let entry = entry.unwrap();
                let (kind, path) = (entry.file_type().unwrap(), entry.path());
                if kind.is_dir() {
                    folders.push(path);
                } else if kind.is_file() && path.extension().is_some_and(|end| end == "rs") {
                    // A few sources of parsers and compilers are broken on purpose.
                    if let Ok(text) = std::fs::read_to_string(&path)
                        && syn::parse_file(&text).is_ok()
                    {
                        agrees(&path.display().to_string(), &text);
                        compared += 1;
                    }
                }
            }
        }
        assert!(compared > 50, "{compared} sources");
        println!("{compared} sources agree");
    }
}
