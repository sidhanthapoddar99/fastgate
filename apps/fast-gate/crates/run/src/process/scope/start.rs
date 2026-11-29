//! The startup checks share one final exec, after the launcher has recorded the producer.

/// The guard's checks run before the workload environment is installed.
const CHECK: &str = r#"check_scope() {
  local root=$1 want=$2 cg limit
  cg=$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)
  case "$cg/" in
    "$want"/*) ;;
    *) echo "fast-gate: this child is in cgroup ${cg:-(unreadable)}, not under $want" >&2; return 1 ;;
  esac
  limit=$(cat "$root${want%/*}/memory.swap.max" 2>/dev/null)
  if [ "$limit" != 0 ]; then
    echo "fast-gate: the run's slice ${want%/*} reads memory.swap.max ${limit:-(unreadable)}, not 0" >&2
    return 1
  fi
}
check_scope "$2" "$3" || exit 125
set -- "$1" "${@:4}"
"#;

/// The parent opens execution by recording the unguarded group, then writing the acknowledgement.
const WAIT: &str = r#"acknowledge() {
  local reply
  IFS= read -r reply
}
acknowledge || exit 125
"#;

pub(super) fn check_script(names: &[&str]) -> Result<String, String> {
    exec_script(CHECK, names)
}

pub(crate) fn wait_script(names: &[&str]) -> Result<String, String> {
    exec_script(WAIT, names)
}

fn exec_script(check: &str, names: &[&str]) -> Result<String, String> {
    let mut text = check.to_owned();
    for i in 0..names.len() {
        text.push_str(&format!("export -n FASTGATE_GUARD_V_{i} || exit 125\n"));
    }
    text.push_str(r#"check_name() {
  local attrs
  if attrs=$(declare -p "$1" 2>/dev/null); then
    attrs=${attrs#declare -}; attrs=${attrs%% *}
    case "$attrs" in *[raA]*) echo "fast-gate: cannot export target variable $1" >&2; return 1;; esac
  fi
}
shopt -s execfail || exit 125
"#);
    for name in names {
        if !valid_name(name) {
            return Err(format!("fast-gate cannot export target variable `{name}`"));
        }
        text.push_str(&format!("check_name {name} || exit 125\n"));
    }
    text.push_str("printf ready > \"$1\" || exit 125\n");
    for (i, name) in names.iter().enumerate() {
        text.push_str(&format!("{name}=${{FASTGATE_GUARD_V_{i}}} "));
    }
    text.push_str(
        r#"exec -- "${@:2}"
# Only a failed exec returns. Truncating the existing marker needs no new space.
: >| "$1"
exit 125
"#,
    );
    Ok(text)
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|c| c == b'_' || c.is_ascii_alphabetic())
        && bytes.all(|c| c == b'_' || c.is_ascii_alphanumeric())
}
