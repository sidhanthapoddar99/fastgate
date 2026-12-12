use fastgate_cache::declared::default_excludes;
use fastgate_workspace::config::CacheSection;
use std::{collections::BTreeSet, fmt::Write};

pub(super) fn write_exclusions(text: &mut String, cache: &CacheSection) {
    let built_in = &cache.default_excludes;
    let mode = if built_in.value {
        "enabled"
    } else {
        "disabled"
    };
    writeln!(text, "\nDeclared cache directory exclusions").expect("writing to a string");
    writeln!(
        text,
        "  Git ignore {}  from {}",
        cache.git_ignore.value, cache.git_ignore.source
    )
    .expect("writing to a string");
    writeln!(
        text,
        "  Built-in list {mode} when Git ignore is off  from {}",
        built_in.source
    )
    .expect("writing to a string");

    let mut shown = BTreeSet::new();
    if built_in.value {
        let names: Vec<_> = default_excludes().collect();
        shown.extend(names.iter().copied());
        writeln!(text, "  {}", names.join(", ")).expect("writing to a string");
    }
    for name in &cache.exclude {
        if shown.insert(name.value.as_str()) {
            writeln!(text, "  {:?}  from {}", name.value, name.source)
                .expect("writing to a string");
        }
    }
    for path in &cache.include_ignored {
        writeln!(text, "  include {:?}  from {}", path.value, path.source)
            .expect("writing to a string");
    }
}
