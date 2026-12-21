use super::*;
use std::ffi::OsStr;

/// The answer for `programs` above, nearest first, and `variables`.
fn who(programs: &[&str], variables: &[(&str, &str)], typed: Typed) -> Starter {
    evidence(programs, variables, typed).settle(|pid| Some(format!("process {pid}")))
}

fn evidence(programs: &[&str], variables: &[(&str, &str)], typed: Typed) -> Evidence {
    let above = (1..).zip(programs).map(|(pid, program)| Ancestor {
        pid,
        program: (*program).into(),
    });
    Evidence {
        above: above.collect(),
        whole: true,
        told: agents::told(variables.iter().copied()),
        ci: false,
        typed,
    }
}

fn agent(name: &str, session: Option<&str>) -> Starter {
    Starter::Agent {
        name: name.into(),
        session: session.map(str::to_owned),
    }
}

const CLAUDE: &[(&str, &str)] = &[
    ("CLAUDECODE", "1"),
    ("AI_AGENT", "claude-code_2-1-346_agent"),
];

#[test]
fn the_nearest_agent_above_wins_over_the_variables_it_inherited() {
    let above = ["bash", "codex", "zsh", "claude", "zsh"];
    let got = who(&above, CLAUDE, Typed::AtPrompt);
    assert_eq!(got, agent("Codex", Some("process 2")));
}

/// Each agent by what it sets and by the program it runs as. What it sets is no input of a test.
#[test]
fn every_agent_is_known_by_its_variables_and_by_its_programs() {
    for (name, variables, programs) in [
        ("Claude Code", "CLAUDECODE=1", "claude"),
        (
            "Codex",
            "CODEX_THREAD_ID=t CODEX_CI=1 CODEX_SANDBOX=seatbelt",
            "codex",
        ),
        ("Antigravity", "ANTIGRAVITY_AGENT=1", "agy"),
        ("Grok", "GROK_AGENT=1", "grok"),
        ("Cursor", "CURSOR_AGENT=1", "cursor-agent"),
        ("Devin", "DEVIN_DIR=/opt/.devin", "devin"),
        ("Pi", "PI_CODING_AGENT=true AI_AGENT=pi AGENT=pi", ""),
        ("OpenCode", "OPENCODE=1 OPENCODE_CLIENT=cli", "opencode"),
        ("Gemini CLI", "GEMINI_CLI=1", ""),
        ("GitHub Copilot", "COPILOT_CLI=1 COPILOT_AGENT=1", "copilot"),
        ("Amp", "AMP_CURRENT_THREAD_ID=t AGENT=amp", "amp"),
        ("Cline", "CLINE_ACTIVE=true", ""),
        ("Crush", "CRUSH=1 AI_AGENT=crush AGENT=crush", "crush"),
        ("Goose", "GOOSE_TERMINAL=1 AGENT=goose", "goose"),
        ("Qwen Code", "QWEN_CODE=1", ""),
        ("Factory Droid", "", "droid"),
        ("Auggie", "AUGMENT_AGENT=1", ""),
        ("Kilo Code", "KILOCODE_FEATURE=cli", ""),
        ("Junie", "JUNIE_SHIM_PATH=/j", ""),
        ("Aider", "", "aider"),
        ("new-agent2", "AI_AGENT=new-agent\u{1b}_2", ""),
        (
            "abcdefghijklmnopqrst",
            "AI_AGENT=abcdefghijklmnopqrstuvwxyz",
            "",
        ),
    ] {
        for (key, value) in variables.split(' ').filter_map(|v| v.split_once('=')) {
            let got = who(&["node"], &[(key, value)], Typed::AtPrompt);
            assert_eq!(got, agent(name, None), "{key}");
            assert!(is_mark(OsStr::new(key), OsStr::new(value)), "{key}");
        }
        for program in programs.split(' ').filter(|p| !p.is_empty()) {
            let got = who(&["sh", program], &[], Typed::NoTerminal);
            assert_eq!(got, agent(name, Some("process 2")));
        }
    }
    assert_eq!(
        who(&[], CLAUDE, Typed::NoTerminal),
        agent("Claude Code", None)
    );
}

#[test]
fn a_setting_of_a_person_names_no_agent() {
    for (key, value) in [
        ("GROK_AGENT", "reviewer"),
        ("AGENT", "build-7"),
        ("CRUSH", ""),
        ("CURSOR_TRACE_ID", "t"),
        ("TERM_PROGRAM", "zed"),
        ("GOOSE_PROVIDER", "x"),
        ("COPILOT_MODEL", "x"),
    ] {
        let got = who(&["zsh"], &[(key, value)], Typed::AtPrompt);
        assert_eq!(got, Starter::Person, "{key}");
        assert!(!is_mark(OsStr::new(key), OsStr::new(value)), "{key}");
    }
}

#[test]
fn without_an_agent_it_is_ci_a_person_or_a_script() {
    let got = |typed| who(&["zsh", "init"], &[], typed);
    assert_eq!(got(Typed::AtPrompt), Starter::Person);
    assert_eq!(got(Typed::NoTerminal), Starter::Script);
    assert_eq!(got(Typed::Unclear), Starter::Unknown);
    let ci = Evidence {
        ci: true,
        ..evidence(&["sh"], &[], Typed::NoTerminal)
    };
    assert_eq!(ci.settle(|_| None), Starter::Ci);
}

#[test]
fn a_ci_server_is_known_by_its_own_variable_too() {
    let named = |name: &str, value: &'static str| named_ci(|n| (n == name).then_some(value));
    assert!(named("CI", "true") && named("JENKINS_URL", "https://ci.example.com/"));
    assert!(!named("CI", "false") && !named("CI", "") && !named("HOME", "true"));
}

#[test]
fn evidence_that_conflicts_or_stays_unread_leaves_it_unknown() {
    let both = [CLAUDE, &[("CODEX_THREAD_ID", "t")]].concat();
    assert_eq!(who(&[], &both, Typed::AtPrompt), Starter::Unknown);
    for typed in [Typed::AtPrompt, Typed::NoTerminal] {
        let unread = Evidence {
            whole: false,
            ..evidence(&["zsh"], &[], typed)
        };
        assert_eq!(unread.settle(|_| None), Starter::Unknown);
    }
}

#[test]
fn it_reads_back_from_json_and_from_its_parts_also_a_later_kind() {
    for starter in [
        agent("Claude Code", Some("1f")),
        Starter::Person,
        Starter::Ci,
        Starter::Script,
        Starter::Unknown,
    ] {
        let (kind, name, session) = starter.parts();
        let own = |text: Option<&str>| text.map(str::to_owned);
        let read = Starter::from_parts(Some(kind), own(name), own(session));
        assert_eq!(read, starter);
        let json = serde_json::to_string(&starter).expect("write");
        assert_eq!(
            serde_json::from_str::<Starter>(&json).expect("read"),
            starter
        );
    }
    let later = serde_json::from_str::<Starter>(r#"{"kind":"robot","name":"x"}"#);
    assert_eq!(later.expect("read"), Starter::Unknown);
}

#[test]
fn a_session_key_is_short_and_stays_the_same_while_its_process_lives() {
    let key = session(std::process::id()).expect("a key");
    assert_eq!(key.len(), 16);
    assert_eq!(session(std::process::id()), Some(key));
}
