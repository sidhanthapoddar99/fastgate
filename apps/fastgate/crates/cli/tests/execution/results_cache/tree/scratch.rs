//! Questions through a test target's authenticated lease temporary directory.

use super::{
    Sample, guard_off, run, sample, sealed_pass_keys, set_input, settle_inputs, store, warm,
};
use std::fs;

const PERL_TARGET: &str = r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'exec /usr/bin/perl scratch.pl "$PWD"']
"#;

const SETUP: &str = r#"
use Fcntl qw(O_RDONLY O_WRONLY O_CREAT O_EXCL);

my ($checkout) = @ARGV;
my $temporary = $ENV{TMPDIR} // die "the test received no TMPDIR";
my $home = $ENV{FASTGATE_HOME} // die "the test received no Fastgate home";
$temporary =~ m{\A\Q$home\E/tmp/[0-9a-f]{64}/[0-9a-f]{64}\z}
    or die "the test did not enter stable private TMPDIR: $temporary";

sub read_file {
    my ($path) = @_;
    open my $in, '<', $path or die "open $path: $!";
    my $value = <$in>;
    close $in or die "close $path: $!";
    return $value;
}

sub create_file {
    my ($path) = @_;
    sysopen my $out, $path, O_WRONLY|O_CREAT|O_EXCL, 0600
        or die "exclusive creation of $path: $!";
    print {$out} "made inside the trace\n" or die "write $path: $!";
    close $out or die "close $path: $!";
}
"#;

fn fixture(body: &str) -> Sample {
    let s = sample(PERL_TARGET);
    fs::write(
        s.dir.path().join("scratch.pl"),
        format!("{SETUP}\n{body}\n"),
    )
    .unwrap();
    s
}

#[test]
fn lease_tmpdir_allows_nested_scratch_but_tracks_the_checkout_symlink_target() {
    if guard_off() {
        return;
    }
    let s = fixture(
        r#"
my $outer = "$temporary/outer";
my $inner = "$outer/inner";
mkdir $outer or die "mkdir $outer: $!";
mkdir $inner or die "mkdir $inner: $!";

my $owned = "$inner/owned.txt";
create_file($owned);
read_file($owned) eq "made inside the trace\n" or die "wrong scratch data";
unlink $owned or die "unlink $owned: $!";

my $alias = "$inner/alias";
symlink "$checkout/input.txt", $alias or die "symlink $alias: $!";
read_file($alias) =~ /\A[AB]\n\z/ or die "wrong checkout data";
unlink $alias or die "unlink $alias: $!";
rmdir $inner or die "rmdir $inner: $!";
rmdir $outer or die "rmdir $outer: $!";
"#,
    );
    warm(&s);
    set_input(&s, "B\n");
    settle_inputs(&s, &[]);
    let edited = run(&s, &[], &[], 0);
    assert_eq!(edited["cache"][0]["decision"], "miss", "{edited}");
}

#[test]
fn a_user_chosen_tmpdir_never_gets_lease_scratch_credit() {
    if guard_off() {
        return;
    }
    let s = fixture(
        r#"
local $ENV{TMPDIR} = $ENV{TT_OUTSIDE_TMPDIR} // die "no outside test directory";
my $path = "$ENV{TMPDIR}/owned.txt";
create_file($path);
read_file($path) eq "made inside the trace\n" or die "wrong scratch data";
unlink $path or die "unlink $path: $!";
"#,
    );
    let outside = s.views.path().join("user-tmpdir");
    fs::create_dir(&outside).unwrap();
    let env = [("TT_OUTSIDE_TMPDIR", outside.to_str().unwrap())];
    settle_inputs(&s, &[&outside]);
    assert_unkeyable(&s, &env);
}

#[test]
fn an_incomplete_trace_cannot_credit_a_deleted_tmpdir_subdirectory() {
    if guard_off() {
        return;
    }
    let s = fixture(
        r#"
my $vanished = "$temporary/vanished";
mkdir $vanished or die "mkdir $vanished: $!";
chdir $vanished or die "chdir $vanished: $!";
rmdir $vanished or die "rmdir $vanished: $!";
sysopen(my $in, 'unavailable', O_RDONLY) and die "unexpected file";
chdir $checkout or die "restore cwd: $!";
"#,
    );
    settle_inputs(&s, &[]);
    assert_unkeyable(&s, &[]);
}

fn assert_unkeyable(s: &Sample, env: &[(&str, &str)]) {
    for _ in 0..2 {
        let fresh = run(s, &[], env, 0);
        assert_eq!(fresh["cache"][0]["decision"], "unkeyable", "{fresh}");
    }
    assert!(store(s).is_none_or(|tree| sealed_pass_keys(s, &tree).is_empty()));
}
