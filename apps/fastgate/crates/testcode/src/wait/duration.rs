//! How long a literal wait lasts: a number, or a product or sum of numbers, in the unit its
//! call takes. A name, such as a constant or a variable, gives no duration.

use crate::find::{children, text};
use tree_sitter::Node;

/// A number literal's value, without `_` separators or a Rust type suffix such as `u64`.
pub fn number(raw: &str) -> Option<f64> {
    let clean: String = raw.chars().filter(|c| *c != '_').collect();
    strip_suffix(&clean).parse::<f64>().ok()
}

fn strip_suffix(s: &str) -> &str {
    for suffix in [
        "u128", "usize", "u64", "u32", "u16", "u8", "i128", "isize", "i64", "i32", "i16", "i8",
        "f64", "f32",
    ] {
        if let Some(rest) = s.strip_suffix(suffix) {
            return rest;
        }
    }
    s
}

/// The value of a literal arithmetic expression: numbers joined by `*`, `+`, `-` or `/`, in
/// parentheses or not.
pub fn eval(node: Node<'_>, src: &[u8]) -> Option<f64> {
    match node.kind() {
        "integer_literal" | "float_literal" | "integer" | "float" | "number" => {
            number(text(node, src))
        }
        "parenthesized_expression" => named(node).first().and_then(|n| eval(*n, src)),
        "binary_expression" | "binary_operator" => {
            let left = eval(node.child_by_field_name("left")?, src)?;
            let right = eval(node.child_by_field_name("right")?, src)?;
            let op = node
                .child_by_field_name("operator")
                .map_or("", |o| text(o, src));
            match op {
                "*" => Some(left * right),
                "+" => Some(left + right),
                "-" => Some(left - right),
                "/" if right != 0.0 => Some(left / right),
                _ => None,
            }
        }
        _ => None,
    }
}

fn named(node: Node<'_>) -> Vec<Node<'_>> {
    children(node)
        .into_iter()
        .filter(|c| c.is_named())
        .collect()
}

/// The milliseconds a Rust `Duration` expression stands for: `Duration::from_secs(5)` and its
/// kin, `Duration::new(s, ns)` and `Duration::ZERO`.
pub fn rust_millis(node: Node<'_>, src: &[u8]) -> Option<f64> {
    let whole = text(node, src);
    if whole.ends_with("Duration::ZERO") {
        return Some(0.0);
    }
    if node.kind() != "call_expression" {
        return None;
    }
    let function = text(node.child_by_field_name("function")?, src);
    let args: Vec<Node<'_>> = named(node.child_by_field_name("arguments")?);
    let unit = function.rsplit("::").next()?;
    let factor = match unit {
        "from_hours" => 3_600_000.0,
        "from_mins" => 60_000.0,
        "from_secs" | "from_secs_f64" | "from_secs_f32" => 1000.0,
        "from_millis" => 1.0,
        "from_micros" => 0.001,
        "from_nanos" => 0.000_001,
        "new" if function.ends_with("Duration::new") && args.len() == 2 => {
            return Some(eval(args[0], src)? * 1000.0 + eval(args[1], src)? / 1_000_000.0);
        }
        _ => return None,
    };
    function
        .contains("Duration")
        .then(|| args.first().and_then(|a| eval(*a, src)))
        .flatten()
        .map(|n| n * factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_drops_its_separators_and_type_suffix() {
        assert_eq!(number("1_000"), Some(1000.0));
        assert_eq!(number("250u64"), Some(250.0));
        assert_eq!(number("0.5f64"), Some(0.5));
        assert_eq!(number("2.5"), Some(2.5));
        assert_eq!(number("TIMEOUT"), None);
    }
}
