//! `config show`: the files that were read, and each value with its place and what it beat.

use crate::commands::load_args::load_options;
use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_diag::Diagnostic;
#[cfg(not(feature = "schema"))]
use fastgate_diag::codes;
use fastgate_workspace::config::show::{Row, effective, set_values};
use fastgate_workspace::config::{LOCAL_FOLDER, LayerKind, LoadOptions, Loaded, load};
use serde::Serialize;

pub(super) fn show(m: &ArgMatches) -> Result<Outcome, Failure> {
    let (options, diagnostics) = load_options(m)?;
    show_config(&options, m.get_flag("effective"), diagnostics)
}

pub(super) fn show_config(
    options: &LoadOptions,
    is_effective: bool,
    mut diagnostics: Vec<Diagnostic>,
) -> Result<Outcome, Failure> {
    let loaded = match load(options) {
        Ok(l) => l,
        Err(d) => {
            diagnostics.extend(d);
            return Err(Failure(diagnostics));
        }
    };
    diagnostics.extend(loaded.warnings.iter().cloned());
    #[cfg(not(feature = "schema"))]
    if is_effective {
        return Err(Diagnostic::error(
            &codes::cli::MISSING_COMMAND,
            "`--effective` is not in this build: it was built without the `schema` feature",
        )
        .into());
    }
    let rows = if is_effective {
        effective(&loaded)
    } else {
        set_values(&loaded)
    };
    let files = files(&loaded);
    Ok(Outcome::new()
        .text(text(&loaded, &files, &rows))
        .field("root", &loaded.root)
        .field("files", &files)
        .field("machine_folder", &loaded.machine_folder)
        .field("effective", is_effective)
        .field("values", &rows)
        .diagnostics(diagnostics)
        .next("fastgate config explain checks.case-limit"))
}

fn text(loaded: &Loaded, files: &[FileRow<'_>], rows: &[Row]) -> String {
    let mut text = format!("root: {}\n", loaded.root.display());
    if let Some(folder) = &loaded.machine_folder {
        text.push_str(&format!(
            "machine settings: {}  from {}\n",
            folder.path.display(),
            folder.source
        ));
    }
    for f in files {
        text.push_str(&format!("{:<8} {}\n", f.layer, f.file.display()));
    }
    text.push('\n');
    rows.iter().for_each(|row| text.push_str(&row_text(row)));
    text
}

/// Every file that was read, the lowest layer first. The files of `.fastgate/` make one layer, so
/// the ones beside `fastgate.yaml` come after the layers.
fn files(loaded: &Loaded) -> Vec<FileRow<'_>> {
    let layers = loaded.layers.iter().filter_map(|layer| {
        Some(FileRow {
            layer: layer_name(&layer.kind),
            file: layer.file.as_deref()?,
        })
    });
    let local = loaded.root.join(LOCAL_FOLDER);
    let beside = loaded
        .includes
        .iter()
        .filter(|_| loaded.written().is_some());
    let beside = beside.map(|file| FileRow {
        layer: layer_name(match file.starts_with(&local) {
            true => &LayerKind::Local,
            false => &LayerKind::Project,
        }),
        file,
    });
    let mut files: Vec<_> = layers.chain(beside).collect();
    files.sort_by_key(|row| row.layer == "local");
    files
}

#[derive(Serialize)]
struct FileRow<'a> {
    layer: &'a str,
    file: &'a std::path::Path,
}

fn row_text(row: &Row) -> String {
    let mut out = format!("{} = {}  ", row.key, row.value);
    match &row.from_key {
        Some(from) => out.push_str(&format!("from {from}, {}\n", row.source)),
        None => out.push_str(&format!("{}\n", row.source)),
    }
    for s in &row.overrides {
        out.push_str(&format!("  overrides {}  {}\n", s.value, s.source));
    }
    out
}

fn layer_name(kind: &LayerKind) -> &'static str {
    match kind {
        LayerKind::Global => "global",
        LayerKind::Reserve => "reserve",
        LayerKind::Project => "project",
        LayerKind::Include => "include",
        LayerKind::Extra => "extra",
        LayerKind::Local => "local",
        LayerKind::Env => "env",
        LayerKind::Flags => "flags",
    }
}
