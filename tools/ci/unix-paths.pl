#!/usr/bin/env perl
# Lists the absolute unix paths and the program names in the string literals of Rust sources.
#   unix-paths.pl FILE...   prints "<entry><tab><file>:<line>" for each one found
# It reads a file as Rust does, not line by line: "…", r"…", r#"…"#, their b and c forms, strings
# over several lines, escapes such as \n and \x2f, and quoted text in doc comments, whose examples
# run as tests. The line is the one the string starts on. A file it cannot read to the end is an error, never a file without paths.
use strict;
use warnings;
use utf8;
use open qw(:std :encoding(UTF-8));

my $method = qr/(?:GET|POST|PUT|PATCH|DELETE|HEAD)/;
my ($file, $src);

sub report {
    my ($entry, $at) = @_;
    my $line = 1 + (substr($src, 0, $at) =~ tr/\n//);
    print "$entry\t$file:$line\n";
}

sub unescape {
    my ($s) = @_;
    my %plain = (n => "\n", t => "\t", r => "\r", 0 => "\0");
    $s =~ s{\\(?:\r?\n\s*()|x([0-9A-Fa-f]{2})|u\{([0-9A-Fa-f_]+)\}|(.))}{
        defined $1 ? '' : defined $2 ? chr hex $2 : defined $3 ? chr hex($3 =~ tr/_//dr)
            : $plain{$4} // $4
    }gse;
    return $s;
}

# A path starts at the front of the text or after a character that cannot belong to a longer
# name, so "a/b", "./a", "{dir}/a" and "https://host/a" hold none. Its root can have any name.
sub paths_in {
    my ($text, $address, $at) = @_;
    while ($text =~ m{(?:^|(?<=[^\w/.\}\)\]*~%\$]))(/{1,2}[^\s/"'`<>|&;,:()\[\]\}*=?!#\\][^\s"'`<>|&;,:()\[\]]*)}gm) {
        my ($path, $start) = ($1, $-[1]);
        my $before = substr($text, 0, $start);
        next if $address && $start == 0;
        next if $before =~ /\b$method \z/;             # "GET /api/…" in a message
        next if $before =~ /:\z/ && $path =~ m{^//};   # https://host
        next if $before =~ /<\z/ && substr($text, $start) =~ m{^/[A-Za-z][\w:-]*\s*>};   # </div>
        report(qq{"$path"}, $at);
    }
    # file:///a and sqlite:///a name no host, so the rest is a path on this machine.
    report(qq{"$1"}, $at) while $text =~ m{\w:///*(/[^\s/"'`<>|&;,()][^\s"'`<>|&;,()]*)}g;
}

# One string literal and the code before it, where earlier strings stand as "…".
sub literal {
    my ($text, $code, $at) = @_;
    $code = substr($code, -200) if length $code > 200;
    report(qq{Command::new("$text"}, $at) if $code =~ /\bCommand::new\( ?\z/;
    report('"/"', $at) if $text =~ m{^/+\z} && $code =~ /\b(?:Path::new|PathBuf::from)\( ?\z/;
    # The address of a web request, told by the call it is an argument of: f("GET", "/api/…"),
    # client.public("/api/…") and revx_call(io, "/api/…"), each also as &format!("/api/…").
    # It is sent to a host and never opened, so its text does not matter.
    my $address = $code =~ m{
        (?: \w\(\ ?"$method",\ ? | \.public\(\ ? | \brevx_call\(\ ?\w+,\ ? )
        (?: &?format!\(\ ? )? \z }x;
    paths_in($text, $address, $at);
}

sub doc_comment {
    my ($text, $at) = @_;
    literal(unescape($1), substr($text, 0, $-[0]), $at) while $text =~ m{"((?:[^"\\\n]|\\.)*)"}g;
}

die "usage: unix-paths.pl FILE...\n" unless @ARGV;
for (@ARGV) {
    $file = $_;
    open my $in, '<', $file or die "$file: $!\n";
    $src = do { local $/; <$in> } // '';
    close $in;
    pos($src) = 0;
    my $code = '';
    while (pos($src) < length $src) {
        my $at = pos $src;
        if ($src =~ m{\G//([^\n]*)}gc) {
            my $comment = $1;
            doc_comment($comment, $at) if $comment =~ m{^[/!]};
        } elsif ($src =~ m{\G/\*}gc) {
            my $depth = 1;
            while ($depth) {
                $src =~ m{\G.*?(/\*|\*/)}gcs or die "$file: a comment has no end\n";
                $depth += $1 eq '/*' ? 1 : -1;
            }
            my $comment = substr($src, $at, pos($src) - $at);
            doc_comment($comment, $at) if $comment =~ m{^/\*[*!]};
        } elsif ($src =~ m{\G[bc]?r(#*)"}gc) {
            my $end = qr/"$1/;
            $src =~ m{\G(.*?)$end}gcs or die "$file: a raw string has no end\n";
            my $text = $1;
            literal($text, $code, $at);
            $code .= $text =~ /^\w*\z/ ? qq{"$text"} : '"…"';
        } elsif ($src =~ m{\G[bc]?"}gc) {
            $src =~ m{\G((?:[^"\\]|\\.)*+)"}gcs or die "$file: a string has no end\n";
            my $text = unescape($1);
            literal($text, $code, $at);
            $code .= $text =~ /^\w*\z/ ? qq{"$text"} : '"…"';
        } elsif ($src =~ m{\Gb?'(?:\\(?:x[0-9A-Fa-f]{2}|u\{[^\}]*\}|.)|[^\\'\n])'}gc) {
            $code .= "' '";
        } elsif ($src =~ m{\G(\w+|\s+|.)}gcs) {
            my $token = $1;
            $code .= $token !~ /^\s/ ? $token : $code =~ / \z/ ? '' : ' ';
        }
        $code = substr($code, -200) if length $code > 4000;
    }
}
