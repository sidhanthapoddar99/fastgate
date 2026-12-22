//! A recipe as a YAML file, each step on a line of its own below its comments.

use super::recipe::{Copies, IDENTITY, Recipe, Step};

pub(super) fn write(recipe: &Recipe) -> String {
    let mut out = String::new();
    comments(&mut out, "", &recipe.above);
    comments(&mut out, "", &recipe.inputs.0);
    out.push_str("inputs:\n");
    for input in &recipe.inputs.1 {
        out.push_str(&format!("  - {}\n", scalar(input)));
    }
    comments(&mut out, "", &recipe.identity.above);
    out.push_str("identity:\n");
    command(&mut out, "  ", "  ", &recipe.identity);
    if let Some(memory) = &recipe.memory {
        out.push_str(&format!("memory: {memory}\n"));
    }
    out.push('\n');
    steps(&mut out, "prepare", &recipe.prepare);
    steps(&mut out, "release", &recipe.release);
    if !recipe.prepare.is_empty() {
        out.push('\n');
    }
    if let Some((above, copies)) = &recipe.copies {
        comments(&mut out, "", above);
        out.push_str(&match copies {
            Copies::AtMost(count) => format!("max-copies: {count}\n"),
            Copies::Batch { max } => format!("copies: {{ min: 2, max: {max} }}\n"),
        });
    }
    steps(&mut out, "start", &recipe.start);
    steps(&mut out, "ready", &recipe.ready);
    steps(&mut out, "stop", &recipe.stop);
    out
}

fn comments(out: &mut String, indent: &str, lines: &[String]) {
    for line in lines {
        out.push_str(&format!("{indent}{line}\n"));
    }
}

fn steps(out: &mut String, key: &str, steps: &[Step]) {
    if steps.is_empty() {
        return;
    }
    out.push_str(&format!("{key}:\n"));
    for step in steps {
        comments(out, "  ", &step.above);
        command(out, "  - ", "    ", step);
    }
}

fn command(out: &mut String, first: &str, rest: &str, step: &Step) {
    let words: Vec<String> = step.run.iter().map(|word| text(word)).collect();
    out.push_str(&format!("{first}run: [{}]\n", words.join(", ")));
    if !step.env.is_empty() {
        let env = step
            .env
            .iter()
            .map(|(key, value)| format!("{key}: {}", text(value)));
        let env: Vec<String> = env.collect();
        out.push_str(&format!("{rest}env: {{ {} }}\n", env.join(", ")));
    }
}

/// A word of a command, in which the core fills braces, so each of the project's is doubled.
fn text(word: &str) -> String {
    match word {
        IDENTITY => scalar("{identity}"),
        _ => scalar(&word.replace('{', "{{").replace('}', "}}")),
    }
}

/// Plain where YAML reads the same text back in every place, else in double quotes. JSON's quoting
/// is YAML's too.
fn scalar(text: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_./-".contains(c);
    let word = text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '.' || c == '/')
        && text.chars().all(safe)
        && text.contains(|c: char| c.is_ascii_alphabetic())
        && !["true", "false", "null", "yes", "no", "on", "off", "y", "n"]
            .contains(&text.to_ascii_lowercase().as_str())
        && !text.starts_with(".i")
        && !text.starts_with(".n")
        && !text.starts_with(".I")
        && !text.starts_with(".N");
    match word {
        true => text.to_owned(),
        false => serde_json::to_string(text).expect("text is JSON"),
    }
}
