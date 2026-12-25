//! Old words in the new form: `{root}` is `{project}`, and a brace that means nothing to fastgate
//! is written twice.

/// `text` with each `{name}` that `new` knows replaced, and every other brace doubled.
pub(super) fn renamed(text: &str, new: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let known = rest
            .strip_prefix('{')
            .and_then(|inner| inner.split_once('}'))
            .and_then(|(name, tail)| Some((new(name)?, tail)));
        match known {
            Some((value, tail)) => {
                out.push_str(&value);
                rest = tail;
            }
            None => {
                out.push_str(&rest[..1].repeat(2));
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A word of a command, or the value of a variable.
pub(super) fn word(text: &str) -> String {
    renamed(text, |name| match name {
        "root" => Some("{project}".to_owned()),
        "junit" | "file" => Some(format!("{{{name}}}")),
        _ => None,
    })
}

pub(super) fn words(texts: &[String]) -> Vec<String> {
    texts.iter().map(|text| word(text)).collect()
}

#[cfg(test)]
mod tests {
    use super::word;

    #[test]
    fn only_a_known_name_stays_in_braces() {
        assert_eq!(word("{root}/a"), "{project}/a");
        assert_eq!(word("echo ${HOME} {file}"), "echo ${{HOME}} {file}");
        assert_eq!(word("awk {print}"), "awk {{print}}");
    }
}
