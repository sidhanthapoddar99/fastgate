#!/usr/bin/env perl
# A single relay for one Bash batch. The two FIFO readers must reach EOF before
# the next request can start, even if Bash already reported the selector exit.
use strict;
use warnings;
use Fcntl qw(O_RDONLY O_WRONLY O_NONBLOCK);
use File::Temp qw(tempdir);
use IO::Select;
use IPC::Open3;
use POSIX ();
use Time::HiRes qw(clock_gettime CLOCK_MONOTONIC);

my ($script, $studio, $first, $count, $seconds, $limit, $targets) = @ARGV;
my $dir = tempdir('batch-XXXXXXXX', TMPDIR => 1, CLEANUP => 1);
# Pass the requests across exec on a separate descriptor. Open3 gives Bash an ack pipe on stdin.
my $requests = POSIX::dup(fileno STDIN);
defined $requests or die "request descriptor did not open";
my @target_args = defined $targets ? ('--targets', $targets) : ();
my ($ack, $control);
my $child = open3($ack, $control, '>&STDERR', 'bash', $script, @target_args,
    '--batch-tests', $studio, $dir, $requests, $first, $count);
POSIX::close($requests);
close STDIN;
binmode STDOUT, ':raw';

sub reject {
    my ($kind, $ordinal) = @_;
    $ordinal ||= $first;
    print STDERR "$kind $ordinal\n";
    exit 2;
}

sub open_pipe {
    my ($name, $ordinal) = @_;
    my $path = "$dir/$name-$ordinal";
    defined POSIX::mkfifo($path, 0600) or reject('protocol', $ordinal);
    sysopen(my $reader, $path, O_RDONLY | O_NONBLOCK) or reject('protocol', $ordinal);
    # Before Bash opens its end, the keeper prevents a premature EOF.
    sysopen(my $keeper, $path, O_WRONLY | O_NONBLOCK) or reject('protocol', $ordinal);
    return ($reader, $keeper);
}

sub readable {
    my ($handles, $deadline, $ordinal) = @_;
    my $remaining = $deadline - clock_gettime(CLOCK_MONOTONIC);
    reject('deadline', $ordinal) if $remaining <= 0;
    my @ready = $handles->can_read($remaining);
    reject('deadline', $ordinal) unless @ready;
    return @ready;
}

sub read_control {
    my ($stage, $ordinal, $bytes, $keepers) = @_;
    $stage->{pending} .= $bytes;
    while ($stage->{pending} =~ s/\A([^\n]*)\n//) {
        my $line = $1;
        my $phase = $stage->{phase};
        if ($line eq "ready $ordinal" && $phase eq 'starting') {
            close $_ or reject('protocol', $ordinal) for @$keepers;
            $stage->{phase} = 'selecting';
        } elsif ($line eq "returned $ordinal" && $phase eq 'selecting' && $ordinal != 0) {
            $stage->{phase} = 'returned';
        } elsif ($line =~ /\Adone ${ordinal} (0|[1-9][0-9]{0,2})\z/
            && ($phase eq 'selecting' || $phase eq 'returned')) {
            $stage->{result} = [$1, $phase eq 'returned' ? 1 : 0];
            $stage->{phase} = 'finished';
        } else {
            reject('protocol', $ordinal);
        }
    }
    reject('protocol', $ordinal) if length($stage->{pending}) > 64;
}

sub collect {
    my ($ordinal) = @_;
    my ($out, $keep_out) = open_pipe('out', $ordinal);
    my ($err, $keep_err) = open_pipe('err', $ordinal);
    my @keepers = ($keep_out, $keep_err);
    my %data = (fileno($out) => '', fileno($err) => '');
    my $handles = IO::Select->new($control, $out, $err);
    my $deadline = clock_gettime(CLOCK_MONOTONIC) + $seconds;
    my %stage = (phase => 'starting', pending => '');
    syswrite($ack, "go\n") == 3 or reject('protocol', $ordinal);
    while ($handles->count > 1 || $stage{phase} ne 'finished') {
        for my $handle (readable($handles, $deadline, $ordinal)) {
            my $read = sysread($handle, my $bytes, 8192);
            defined $read or reject('protocol', $ordinal);
            if ($handle == $control) {
                $read or reject('protocol', $ordinal);
                read_control(\%stage, $ordinal, $bytes, \@keepers);
            } elsif ($read) {
                my $stream = \$data{fileno($handle)};
                $$stream .= $bytes;
                reject('limit', $ordinal) if length($$stream) > $limit;
            } else {
                $handles->remove($handle);
            }
        }
    }
    $stage{pending} eq '' or reject('protocol', $ordinal);
    unlink "$dir/out-$ordinal", "$dir/err-$ordinal";
    return (@{$stage{result}}, @data{fileno($out), fileno($err)});
}

my ($setup_exit, undef, $catalog, $setup) = collect(0);
$setup_exit == 0 or reject('protocol', $first);
print "batch $count\ncatalog ", length($catalog), " ", length($setup), "\n", $catalog, $setup;

for my $ordinal ($first .. $first + $count - 1) {
    my ($code, $returned, $out, $err) = collect($ordinal);
    my $lines = $out =~ tr/\n/\n/;
    print "case $ordinal $code $returned $lines ", length($out), " ", length($err), "\n", $out, $err;
}
syswrite($ack, "go\n") == 3 or reject('protocol', $first);
close $ack or reject('protocol', $first);
readable(IO::Select->new($control), clock_gettime(CLOCK_MONOTONIC) + $seconds, $first);
my $extra = sysread($control, my $unused, 1);
defined($extra) && $extra == 0 or reject('protocol', $first);
waitpid($child, 0) == $child && $? == 0 or reject('protocol', $first);
print "done $count\n";
