use super::*;

fn line(args: &[&str]) -> String {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    command_line("C:\\tools\\t.exe", &args).expect("a command line")
}

#[test]
fn the_program_is_always_quoted_and_plain_arguments_are_not() {
    assert_eq!(line(&["a", "b"]), "\"C:\\tools\\t.exe\" a b");
}

#[test]
fn arguments_follow_the_standard_librarys_quoting() {
    for (arg, quoted) in [
        ("", "\"\""),
        ("two words", "\"two words\""),
        ("tab\there", "\"tab\there\""),
        ("say \"hi\"", "\"say \\\"hi\\\"\""),
        ("a\\b", "a\\b"),
        ("a\\\"b", "a\\\\\\\"b"),
        ("dir\\", "dir\\"),
        ("my dir\\", "\"my dir\\\\\""),
        ("my dir\\\\", "\"my dir\\\\\\\\\""),
    ] {
        assert_eq!(
            line(&[arg]),
            format!("\"C:\\tools\\t.exe\" {quoted}"),
            "{arg:?}"
        );
    }
}

#[test]
fn what_no_command_line_can_carry_is_an_error() {
    assert!(command_line("a\"b.exe", &[]).is_err());
    assert!(command_line("t.exe", &["a\0b".to_owned()]).is_err());
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[test]
fn a_set_variable_replaces_one_of_any_case() {
    let inherited = vec![(wide("Path"), wide("C:\\old")), (wide("HOME"), wide("h"))];
    let vars = merged(inherited, &[("PATH".to_owned(), "C:\\new".to_owned())]);
    assert_eq!(
        vars,
        vec![(wide("HOME"), wide("h")), (wide("PATH"), wide("C:\\new"))]
    );
}

#[test]
fn the_block_is_sorted_without_case_and_ends_in_two_nuls() {
    let vars = vec![
        (wide("b"), wide("2")),
        (wide("A"), wide("1")),
        (wide("=C:"), wide("C:\\")),
    ];
    let block = environment_block(vars).expect("a block");
    assert_eq!(String::from_utf16_lossy(&block), "=C:=C:\\\0A=1\0b=2\0\0");
}

#[test]
fn an_empty_environment_is_still_two_nuls() {
    assert_eq!(environment_block(Vec::new()).expect("a block"), vec![0, 0]);
}

#[test]
fn a_variable_no_block_can_carry_is_an_error() {
    for (name, value) in [("", "v"), ("a=b", "v"), ("a", "v\0")] {
        assert!(
            environment_block(vec![(wide(name), wide(value))]).is_err(),
            "{name:?}"
        );
    }
}

#[test]
fn the_gate_opens_on_the_start_line_and_takes_nothing_after_it() {
    let mut input: &[u8] = b"start\nmore";
    read_gate(&mut input).expect("opened");
    assert_eq!(input, b"more");
}

#[test]
fn a_starter_that_ends_or_says_something_else_keeps_the_gate_shut() {
    let ended = read_gate(&b"sta"[..]).expect_err("ended");
    assert_eq!(ended.kind(), io::ErrorKind::UnexpectedEof);
    let other = read_gate(&b"stop\n"[..]).expect_err("another line");
    assert_eq!(other.kind(), io::ErrorKind::InvalidData);
}

/// A reader that gives `data`, then fails every later read with `end`.
struct Ends {
    data: &'static [u8],
    end: io::ErrorKind,
}

impl Read for Ends {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.data.is_empty() {
            return Err(io::Error::from(self.end));
        }
        let n = buf.len().min(self.data.len());
        buf[..n].copy_from_slice(&self.data[..n]);
        self.data = &self.data[n..];
        Ok(n)
    }
}

#[test]
fn a_pipe_whose_writer_closed_reads_to_its_end_and_other_errors_stay_errors() {
    let mut text = String::new();
    Output(Ends {
        data: b"out-line",
        end: io::ErrorKind::BrokenPipe,
    })
    .read_to_string(&mut text)
    .expect("the end");
    assert_eq!(text, "out-line");
    let mut other = Output(Ends {
        data: b"",
        end: io::ErrorKind::PermissionDenied,
    });
    let error = other.read(&mut [0; 4]).expect_err("an error");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
}
