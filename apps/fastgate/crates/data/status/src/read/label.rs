//! The target a queue lease names, as a person reads it.
//!
//! fastgate's runs label a lease `run:<kind>:<target>`. A run of one target adds its runner
//! (`:rust` or `:cargo-test`) and then a 64-hex-digit digest of its inputs; a part adds
//! `::<part>`. A label of any other form, such as `typecheck`, is shown as it is, so a form this
//! does not know is never renamed into something it is not.

/// What a queue label names.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Named {
    /// The target as the views show it.
    pub shown: String,
    /// The target of a whole-target run, whose usual time the store keeps. A part, a prepare
    /// step or a reused result takes a different time, so it has none.
    pub timed: Option<String>,
}

pub(crate) fn named(label: &str) -> Named {
    let Some(kind) = label.strip_prefix("run:") else {
        return plain(label);
    };
    let kind = without_runner(without_digest(kind));
    let (shown, timed) = if let Some(target) = kind.strip_prefix("target:") {
        (target.to_owned(), Some(target.to_owned()))
    } else if let Some(target) = kind.strip_prefix("published-target:") {
        (format!("{target} · reused"), None)
    } else if let Some(target) = kind.strip_prefix("prepare:") {
        (format!("{target} · prepare"), None)
    } else if let Some(part) = kind
        .strip_prefix("part:")
        .or_else(|| kind.strip_prefix("published-part:"))
    {
        (part.replacen("::", " · ", 1), None)
    } else if kind == "targets" {
        ("several targets".to_owned(), None)
    } else if kind == "outputs" {
        ("outputs of a run".to_owned(), None)
    } else {
        return plain(label);
    };
    if shown.is_empty() {
        return plain(label);
    }
    Named { shown, timed }
}

fn plain(label: &str) -> Named {
    Named {
        shown: label.to_owned(),
        timed: None,
    }
}

fn without_digest(kind: &str) -> &str {
    match kind.rsplit_once(':') {
        Some((rest, digest))
            if digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            rest
        }
        _ => kind,
    }
}

fn without_runner(kind: &str) -> &str {
    kind.strip_suffix(":rust")
        .or_else(|| kind.strip_suffix(":nextest"))
        .or_else(|| kind.strip_suffix(":cargo-test"))
        .unwrap_or(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "2205f72564adf7724679ce1c486a970d5b8b36d9866cfcce3e54a50fa4e000bb";

    fn shown(label: &str) -> (String, Option<String>) {
        let n = named(label);
        (n.shown, n.timed)
    }

    #[test]
    fn a_whole_target_run_shows_its_target_and_takes_its_usual_time() {
        for label in [
            "run:target:api".to_owned(),
            "run:target:api:nextest".to_owned(),
            format!("run:target:api:{DIGEST}"),
            format!("run:target:api:cargo-test:{DIGEST}"),
            format!("run:target:api:rust:{DIGEST}"),
        ] {
            assert_eq!(shown(&label), ("api".into(), Some("api".into())), "{label}");
        }
    }

    #[test]
    fn parts_prepares_and_reused_results_show_their_kind_and_take_no_usual_time() {
        assert_eq!(
            shown("run:part:api::shard-2"),
            ("api · shard-2".into(), None)
        );
        assert_eq!(
            shown("run:published-part:api::shard-2"),
            ("api · shard-2".into(), None)
        );
        assert_eq!(
            shown("run:prepare:web:nextest"),
            ("web · prepare".into(), None)
        );
        assert_eq!(
            shown("run:published-target:web"),
            ("web · reused".into(), None)
        );
        assert_eq!(shown("run:targets"), ("several targets".into(), None));
        assert_eq!(shown("run:outputs"), ("outputs of a run".into(), None));
    }

    #[test]
    fn a_label_of_another_form_is_shown_as_it_is() {
        for label in ["typecheck", "lint", "run:something-new:x", "run:target:"] {
            assert_eq!(shown(label), (label.to_owned(), None), "{label}");
        }
        let short = "run:target:api:abc";
        assert_eq!(shown(short).0, "api:abc", "only a whole digest is dropped");
    }
}
