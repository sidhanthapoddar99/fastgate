use super::*;
use crate::commands::run::{gate, machine};
use fastgate_cache::declared::SelectionMemo;
use fastgate_config::{Find, LoadOptions, Loaded};
use fastgate_home::{Home, Located, ProjectId, Source as HomeSource};
use fastgate_passes::Batch;
use fastgate_queue::RunId;
use fastgate_tree::ShapeBuilder;
use std::{fs, path::Path};

const CONFIG: &str = r#"
[target.files]
runner = "command"
per-file = {files = ["*.test"], command = ["/bin/true", "{file}"]}
"#;

fn checkout() -> (tempfile::TempDir, Loaded, Home) {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let folder = tempfile::tempdir_in(target.canonicalize().unwrap()).unwrap();
    let root = folder.path().join("checkout");
    fs::create_dir(&root).unwrap();
    for (file, contents) in [
        ("fastgate.toml", CONFIG),
        ("a-related.test", "ok"),
        ("b-unrelated.test", "ok"),
        ("c-unrecorded.test", "ok"),
        ("d-direct.test", "ok"),
        ("src.js", "new"),
        ("other.js", "untouched"),
    ] {
        fs::write(root.join(file), contents).unwrap();
    }
    let loaded = fastgate_config::load(&LoadOptions::files_only(Find::File(
        root.join("fastgate.toml"),
    )))
    .unwrap();
    let home = Home::open(&Located {
        path: folder.path().join("home"),
        source: HomeSource::Default,
    })
    .unwrap();
    (folder, loaded, home)
}

fn shape(store: &Store, batch: &mut Batch, source: &Source<'_, '_>, file: &str, dependency: &str) {
    let recipe = recipe::prepare_file(source, "files", file).unwrap();
    let weak = store.weak_for_target("files", &recipe.recipe).unwrap();
    let mut shape = ShapeBuilder::new();
    for path in [file, dependency] {
        let label = Label::new(Root::Checkout, path.as_bytes()).unwrap();
        shape.ask(&label, Ask::READ).unwrap();
    }
    batch.shape(&weak, &shape.finish().unwrap()).unwrap();
}

#[test]
fn a_source_edit_selects_its_recorded_file_without_warming_the_cold_inventory() {
    let (_folder, loaded, home) = checkout();
    let project = ProjectId::explicit("pregate-cases").unwrap();
    let names = ["files".into()];
    let picked = crate::runview::named(&loaded, &names).unwrap();
    let run = RunId::new("idle-file-shape").unwrap();
    let work = machine::Work {
        result_reuse: true,
        ..gate::work(&loaded, &project, &picked, &run)
    };
    let memo = SelectionMemo::default();
    let source = Source::batch(&work, &home, &memo, std::env::vars_os().collect());
    let store = fastgate_reuse::open_store(&home, &project).unwrap();
    let mut batch = Batch::new();
    shape(&store, &mut batch, &source, "a-related.test", "src.js");
    shape(&store, &mut batch, &source, "b-unrelated.test", "other.js");
    assert!(store.publish(&batch, &[]).unwrap().is_some());

    let job = Job {
        target: "files".into(),
        files: vec!["d-direct.test".into()],
        edited: vec!["d-direct.test".into(), "src.js".into()],
    };
    let files = [
        "a-related.test",
        "b-unrelated.test",
        "c-unrecorded.test",
        "d-direct.test",
    ]
    .map(str::to_owned);
    let got: Vec<_> = affected(&source, &job, &files)
        .unwrap()
        .into_iter()
        .map(|(file, _)| file)
        .collect();
    assert_eq!(got, ["d-direct.test", "a-related.test"]);
}

#[test]
fn a_new_entry_can_affect_a_file_that_listed_its_directory() {
    let mut questions = ShapeBuilder::new();
    let listed = Label::new(Root::Checkout, b"inputs").unwrap();
    let walked = Label::new(Root::Checkout, b"source/known.js").unwrap();
    questions.ask(&listed, Ask::LIST).unwrap();
    questions.ask(&walked, Ask::READ).unwrap();
    let shape = questions.finish().unwrap();
    let edit = |path| Label::new(Root::Checkout, path).unwrap();
    assert!(asks_about_edit(&shape, &[edit(b"inputs/new.js")]));
    assert!(!asks_about_edit(&shape, &[edit(b"source/new.js")]));
}
