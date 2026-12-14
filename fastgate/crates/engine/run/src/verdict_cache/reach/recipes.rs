//! The recipes of a `Makefile` or a `justfile` that a command's words reach.

use std::collections::BTreeSet;

/// A recipe with its names and its lines, or the lines between recipes, which have no name.
struct Block<'t> {
    names: Vec<&'t str>,
    lines: Vec<&'t str>,
}

/// The lines of the recipes that `words` name, of those that these need, and of everything outside
/// a recipe. Without a name the first recipe is meant, as both programs do. The names come first,
/// so the same choice reads alike.
pub(super) fn reached(text: &str, words: &[String]) -> (String, String) {
    let blocks = blocks(text);
    let named = |block: &&Block<'_>, words: &BTreeSet<&str>| {
        // A name with a pattern or a variable can be any.
        let any = |name: &&str| name.contains(['%', '$']);
        block
            .names
            .iter()
            .any(|name| words.contains(name) || any(name))
    };
    let mut wanted: BTreeSet<&str> = words.iter().map(String::as_str).collect();
    if !blocks
        .iter()
        .any(|block| block.names.iter().any(|name| wanted.contains(name)))
    {
        let first = blocks.iter().flat_map(|block| &block.names);
        wanted.extend(first.copied().find(|name| !name.starts_with('.')));
    }
    let mut taken: Vec<bool> = blocks.iter().map(|block| block.names.is_empty()).collect();
    loop {
        let mut more = false;
        for (block, taken) in blocks.iter().zip(&mut taken) {
            if !*taken && named(&block, &wanted) {
                (*taken, more) = (true, true);
                let words = block.lines.iter().flat_map(|line| {
                    line.split(|c: char| c.is_whitespace() || "():@;&|".contains(c))
                });
                wanted.extend(words);
            }
        }
        if !more {
            break;
        }
    }
    let taken = blocks.iter().zip(&taken).filter(|(_, taken)| **taken);
    let (mut names, mut lines) = (Vec::new(), Vec::new());
    for (block, _) in taken {
        names.extend(block.names.iter().copied());
        lines.extend(block.lines.iter().copied());
    }
    (names.join(" "), lines.join("\n"))
}

fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut blocks = vec![Block {
        names: Vec::new(),
        lines: Vec::new(),
    }];
    for line in text.lines() {
        let inside = line.starts_with([' ', '\t']) || line.trim().is_empty();
        let head = (!inside && !line.starts_with('#')).then(|| line.split_once(':'));
        match head.flatten() {
            Some((names, rest)) if !rest.starts_with(['=', ':']) && !names.contains('=') => {
                let names = names.split_whitespace();
                blocks.push(Block {
                    names: names.map(|name| name.trim_start_matches('@')).collect(),
                    lines: vec![rest],
                });
            }
            _ if inside => blocks.last_mut().expect("the first one").lines.push(line),
            _ => blocks.push(Block {
                names: Vec::new(),
                lines: vec![line],
            }),
        }
    }
    blocks
}
