use super::{digest, test_blocks};

const BASE: &str = "pub fn add(a: u32, b: u32) -> u32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds() {
        assert_eq!(add(1, 2), 3);
    }
}

pub fn here() -> u32 {
    line!()
}
";

fn same(old: &str, new: &str) -> bool {
    digest(old).expect("old shape") == digest(new).expect("new shape")
}

#[test]
fn an_edit_inside_a_test_block_that_keeps_its_lines_keeps_the_shape() {
    let changed = BASE.replace("add(1, 2), 3", "add(2, 2), 4");
    assert!(same(BASE, &changed));
    let longer = BASE.replace("add(1, 2), 3", "add(1, 2), 3, \"a longer message\"");
    assert!(
        same(BASE, &longer),
        "a longer line inside keeps every later position"
    );
}

#[test]
fn a_test_block_that_grows_above_code_changes_the_shape() {
    let grown = BASE.replace(
        "    #[test]\n    fn adds",
        "    #[test]\n    fn more() {}\n\n    #[test]\n    fn adds",
    );
    assert!(!same(BASE, &grown), "the code below now has other lines");
    let wider_end = BASE.replace("    }\n}\n\npub fn here", "    }\n }\n\npub fn here");
    assert!(
        !same(BASE, &wider_end),
        "the code after it could share its last line"
    );
}

#[test]
fn a_block_at_the_end_may_grow() {
    let last = "pub fn f() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn a() {}\n}\n";
    let grown = last.replace("fn a() {}", "fn a() {}\n\n    #[test]\n    fn b() {}");
    assert!(same(last, &grown));
}

#[test]
fn every_byte_outside_the_blocks_counts() {
    for (from, to) in [
        ("a + b", "b + a"),
        ("pub fn add", "/// Adds.\npub fn add"),
        ("    line!()", "    line!() // the line"),
        ("pub fn here", "pub  fn here"),
    ] {
        assert!(!same(BASE, &BASE.replace(from, to)), "{to}");
    }
}

#[test]
fn only_a_test_module_that_is_its_own_item_is_stripped() {
    let shapes = [
        "#[cfg(test)]\nmod tests { fn a() {} }\n",
        "#[cfg(test)]\npub(crate) mod tests { fn a() {} }\n",
        "/// Tests.\n#[cfg(test)]\n#[allow(dead_code)]\nmod tests { fn a() {} }\n",
        "#![allow(unused)]\n#[cfg(test)]\nmod tests { fn a() {} }\n",
        "fn f() {}\n#[cfg(test)]\nmod tests { fn a() {} }\n",
        "use x::y;\n#[cfg(test)]\nmod tests { fn a() {} }\n",
    ];
    for source in shapes {
        assert_eq!(test_blocks(source).expect("lexes").len(), 1, "{source}");
    }
    let kept = [
        "#[cfg(any(test, feature = \"x\"))]\nmod tests { fn a() {} }\n",
        "#[cfg(test)]\nmod tests;\n",
        "#[cfg(test)]\nfn helper() {}\n",
        "#[my_macro]\n#[cfg(test)]\nmod tests { fn a() {} }\n",
        "fn f() {\n#[cfg(test)]\nmod tests { fn a() {} }\n}\n",
        "m! {\n#[cfg(test)]\nmod tests { fn a() {} }\n}\n",
        "const S: &str = \"#[cfg(test)] mod tests { }\";\n",
    ];
    for source in kept {
        assert_eq!(test_blocks(source).expect("lexes").len(), 0, "{source}");
    }
}

#[test]
fn an_edit_in_a_block_that_is_not_stripped_changes_the_shape() {
    let old = "#[cfg(any(test, doc))]\nmod tests { fn a() {} }\n";
    assert!(!same(old, &old.replace("fn a", "fn b")));
}

#[test]
fn a_block_added_or_removed_changes_the_shape() {
    let without = "pub fn f() {}\n";
    let with = "pub fn f() {}\n\n#[cfg(test)]\nmod tests {}\n";
    assert!(!same(without, with));
}

#[test]
fn text_with_unpaired_brackets_has_no_shape() {
    assert_eq!(digest("fn f() {\n"), None);
    assert_eq!(digest("fn f() }\n"), None);
    assert_eq!(digest("fn f() { (] }\n"), None);
}

#[test]
fn braces_in_a_test_block_s_strings_and_comments_do_not_end_it() {
    let source = "#[cfg(test)]\nmod tests {\n    const A: &str = \"}\";\n    // }\n    const B: char = '}';\n}\nfn after() {}\n";
    let blocks = test_blocks(source).expect("lexes");
    assert_eq!(blocks.len(), 1);
    assert!(source[blocks[0].end..].starts_with("\nfn after"));
}
