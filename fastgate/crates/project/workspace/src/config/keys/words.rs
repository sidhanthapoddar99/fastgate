//! The one reading of `{name}` in a word of the config. `{{` and `}}` stand for a brace.

/// `text` with each `{name}` in place of what `value` gives for the name. An error says which name
/// has no value, or that a brace has no pair.
pub fn expand(
    mut text: &str,
    mut value: impl FnMut(&str) -> Result<String, String>,
) -> Result<String, String> {
    let mut made = String::with_capacity(text.len());
    while let Some(at) = text.find(['{', '}']) {
        made.push_str(&text[..at]);
        text = &text[at..];
        if text.starts_with("{{") || text.starts_with("}}") {
            made.push_str(&text[..1]);
            text = &text[2..];
            continue;
        }
        let (name, rest) = text
            .strip_prefix('{')
            .and_then(|text| text.split_once('}'))
            .ok_or("unpaired brace")?;
        made.push_str(&value(name)?);
        text = rest;
    }
    made.push_str(text);
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::expand;

    #[test]
    fn a_name_takes_its_value_and_a_doubled_brace_is_a_brace() {
        let value = |name: &str| match name {
            "mode" => Ok("{dev}".to_owned()),
            _ => Err(format!("no `{name}`")),
        };
        for (text, made) in [
            ("--{mode}", Ok("--{dev}")),
            ("{{mode}}", Ok("{mode}")),
            ("{{{mode}}}", Ok("{{dev}}")),
            ("plain", Ok("plain")),
            ("{other}", Err("no `other`")),
            ("{mode", Err("unpaired brace")),
            ("mode}", Err("unpaired brace")),
        ] {
            let told = expand(text, value);
            assert_eq!(told.as_deref().map_err(String::as_str), made, "{text}");
        }
    }
}
