//! What unit tests of several commands share: the committed schemas of the JSON documents, and the
//! second golden set, which holds what Windows and macOS print, apart from the Linux corpus.

use fastgate_exec::isolation::fake::Profile;
use serde_json::{Value, json};
use std::path::Path;

/// The committed schema of `name`, with the envelope bundled as `fastgate schema` bundles it.
pub(crate) fn validator(name: &str) -> jsonschema::Validator {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schemas/commands");
    let read = |name: &str| -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join(name)).expect("read schema"))
            .expect("schema is JSON")
    };
    let mut schema = read(name);
    let mut envelope = read("envelope.json");
    envelope.as_object_mut().expect("object").remove("$schema");
    envelope["$id"] = Value::from("envelope.json");
    if schema.get("$defs").is_none() {
        schema["$defs"] = json!({});
    }
    schema["$defs"]["envelope"] = envelope;
    jsonschema::validator_for(&schema).unwrap_or_else(|e| panic!("not a valid schema: {e}"))
}

/// Fails when `doc` does not pass the schema.
pub(crate) fn valid(schema: &jsonschema::Validator, doc: &Value, what: &str) {
    let errors: Vec<String> = schema
        .iter_errors(doc)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:#?}\n{doc:#}");
}

/// Compares `now` with the committed `tests/golden/profiles/<profile>/<file>`, or writes it
/// under `FASTGATE_WRITE_GOLDEN`.
pub(crate) fn golden(profile: Profile, file: &str, now: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/profiles")
        .join(profile.name())
        .join(file);
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the golden folder");
        std::fs::write(&path, now).expect("writing the golden file");
        return;
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} could not be read: {e}", path.display()));
    assert_eq!(now, committed, "{} changed", path.display());
}
