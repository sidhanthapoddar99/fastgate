//! What a file in `recipes/` becomes.

use super::{Files, blocks, exported, named};
use crate::config::de::{Sink, Sourced, read};
use crate::config::keys::recipe::BlockDef;
use crate::config::tree::yaml_doc;
use fastgate_diag::Diagnostic;
use std::collections::BTreeMap;
use std::path::Path;

fn files(texts: &[(&str, &str)]) -> Files {
    let file = |(name, text): &(&str, &str)| {
        let node = yaml_doc::parse(text, Path::new("r.yaml")).expect("parses");
        let sink = Sink::default();
        let file = read(&node, "", &sink);
        assert!(sink.is_empty(), "{:#?}", sink.into_diagnostics());
        ((*name).to_owned(), file.expect("reads"))
    };
    texts.iter().map(file).collect()
}

fn lowered(texts: &[(&str, &str)]) -> (BTreeMap<String, Sourced<BlockDef>>, Vec<Diagnostic>) {
    let mut faults = Vec::new();
    (blocks(&files(texts), &mut faults), faults)
}

const ENGINE: &str = "\
language: python
env: { MODE: slow, DATA: data }
limit: 5m
recipes: [types]
blocks:
  data:
    run:
      - [python, clean.py]
      - [python, words.py]
    env: { MODE: fast }
  wasm:
    language: rust
    depends-on: [data]
    run: [make]
";
const TYPES: &str = "run: [types]\nwrites: [t.d.ts]\n";

fn texts(list: &[Sourced<String>]) -> Vec<&str> {
    list.iter().map(|at| at.value.as_str()).collect()
}

#[test]
fn each_block_has_its_own_words_over_those_of_its_file() {
    let (blocks, faults) = lowered(&[("engine", ENGINE), ("types", TYPES)]);
    assert!(faults.is_empty(), "{faults:#?}");
    assert_eq!(
        blocks.keys().collect::<Vec<_>>(),
        ["engine.data", "engine.wasm", "types"]
    );
    let data = &blocks["engine.data"].value;
    assert_eq!(data.run.len(), 2);
    assert_eq!(data.env["MODE"].value, "fast");
    assert_eq!(data.env["DATA"].value, "data");
    assert_eq!(texts(&data.depends_on), ["types"]);
    let wasm = &blocks["engine.wasm"].value;
    assert_eq!(wasm.run[0].value, ["make"]);
    assert_eq!(texts(&wasm.depends_on), ["types", "engine.data"]);
    assert_ne!(wasm.language, data.language);
    assert_eq!(wasm.limit.as_ref().unwrap().value, "5m");
}

#[test]
fn a_whole_recipe_stands_for_each_of_its_blocks() {
    let files = files(&[("engine", ENGINE), ("types", TYPES)]);
    for (name, whole) in [
        ("engine", vec!["engine.data", "engine.wasm"]),
        ("engine.data", vec!["engine.data"]),
        ("types", vec!["types"]),
        ("gone", vec!["gone"]),
    ] {
        let at = Sourced::default_value(name.to_owned());
        assert_eq!(texts(&named(&files, &at)), whole);
    }
}

#[test]
fn what_a_recipe_cannot_say_is_told_with_the_way_out() {
    for (text, why) in [
        (
            "run: [x]\nblocks: { a: { run: [x] } }",
            "write `run` in a block",
        ),
        ("blocks: {}", "has no block"),
        (
            "run: [{ run: [x], background: true }]",
            "stays on is a service",
        ),
        (
            "blocks: { a: { run: [x], depends-on: [types] } }",
            "name `types` in `recipes:`",
        ),
    ] {
        let (_, faults) = lowered(&[("r", text), ("types", TYPES)]);
        assert_eq!(faults.len(), 1, "{text}: {faults:#?}");
        assert!(faults[0].cause.contains(why), "{:?}", faults[0]);
    }
}

#[test]
fn a_check_gets_the_exported_variables_of_the_blocks_that_it_names() {
    let own = "run: [make]\nargs: { out: build }\nenv: { DIR: '{project}/{out}/{{x}}', IN: in }\n\
               request: { PORT: port }\nexport: [DIR]\n";
    let get = |texts: &[(&str, &str)]| {
        let (blocks, mut faults) = lowered(texts);
        assert!(faults.is_empty(), "{faults:#?}");
        let names: Vec<_> = blocks.iter().map(|(name, block)| Sourced {
            value: name.clone(),
            source: block.source.clone(),
            key: block.key.clone(),
        });
        let names = names.collect::<Vec<_>>();
        let env = exported(&blocks, &names, &mut faults);
        let env = env.into_iter().map(|(name, text)| (name, text.value));
        let said = faults.into_iter().map(|fault| fault.cause);
        (env.collect::<Vec<_>>(), said.collect::<Vec<_>>())
    };
    let given = ("DIR".to_owned(), "{project}/build/{{x}}".to_owned());
    assert_eq!(
        get(&[("a", own), ("types", TYPES)]),
        (vec![given.clone()], vec![])
    );
    assert_eq!(
        get(&[("a", own), ("b", own)]),
        (vec![given.clone()], vec![])
    );
    let other = "run: [make]\nenv: { DIR: there }\nexport: [DIR]\n";
    let (env, said) = get(&[("a", own), ("b", other)]);
    assert_eq!(env, [given]);
    assert!(said[0].contains("`DIR` from two recipes"), "{said:?}");
    for (name, why) in [("PORT", "has ended"), ("OUT", "not in `env`")] {
        let text = own.replace("[DIR]", &format!("[{name}]"));
        let (env, said) = get(&[("a", &text)]);
        assert!(env.is_empty() && said[0].contains(why), "{said:?}");
    }
}
