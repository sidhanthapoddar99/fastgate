//! The canonical systemd object address for an activation already proved by its invocation ID.

use crate::isolation::systemd::client::valid_invocation;

pub(super) fn for_invocation(invocation: &str) -> Result<String, String> {
    if !valid_invocation(invocation) {
        return Err("invalid systemd invocation ID".into());
    }
    let id = invocation.to_ascii_lowercase();
    // The manager decodes the label and resolves a 128-bit ID before trying unit names.
    // Its bus label encoder escapes a leading digit as the hex code of that digit.
    let escape = if id.as_bytes()[0].is_ascii_digit() {
        "_3"
    } else {
        ""
    };
    Ok(format!("/org/freedesktop/systemd1/unit/{escape}{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_nonzero_ids_with_the_manager_label_encoding() {
        assert_eq!(
            for_invocation("0123456789ABCDEF0123456789ABCDEF").unwrap(),
            "/org/freedesktop/systemd1/unit/_30123456789abcdef0123456789abcdef"
        );
        assert_eq!(
            for_invocation("FEDCBA9876543210FEDCBA9876543210").unwrap(),
            "/org/freedesktop/systemd1/unit/fedcba9876543210fedcba9876543210"
        );
        for invalid in ["", "0".repeat(32).as_str(), "some.slice", "../self"] {
            assert!(for_invocation(invalid).is_err());
        }
    }
}
