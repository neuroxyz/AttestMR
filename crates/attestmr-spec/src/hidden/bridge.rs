//! Running a project's CLI from black-box tests. The tests run in a Python
//! container; the CLI only works in the project's own image, next to the
//! built program. A small bridge in the service container runs the CLI per
//! request. Images differ in what they have, so the bridge exists in Perl
//! (in every Debian or Ubuntu based image), Python and PHP (the Alpine
//! Composer image); the first one present is used.
//!
//! Protocol: HTTP POST. Body lines: the argument count, each argument in
//! hex, then stdin in hex. Answer lines: exit code, stdout hex, stderr hex.
//! Hex needs no library in any of the three languages.

pub const PORT: u16 = 7070;

pub const PERL: &str = r#"use strict; use warnings; use IO::Socket::INET;
my ($port, $cmd) = @ARGV;
my $s = IO::Socket::INET->new(LocalAddr => "0.0.0.0", LocalPort => $port, Listen => 16, ReuseAddr => 1) or die "bridge: $!";
$| = 1; print "attestmr cli bridge listening\n";
my $n = 0;
while (my $c = $s->accept) {
  my ($len, $line) = (0, "");
  while (defined($line = <$c>)) { last if $line =~ /^\r?\n$/; $len = $1 if $line =~ /^content-length:\s*(\d+)/i; }
  my $body = ""; read($c, $body, $len) if $len;
  my @l = split /\n/, $body, -1; my $argc = shift @l // 0;
  my @args = map { pack("H*", $_) } splice(@l, 0, $argc);
  my $in = pack("H*", shift(@l) // "");
  $n++; my $base = "/tmp/attestmr-cli-$$-$n";
  open(my $fh, ">", "$base.in") or die; print $fh $in; close $fh;
  system("sh", "-c", "$cmd \"\$@\" <\"$base.in\" >\"$base.out\" 2>\"$base.err\"", "sh", @args);
  my $code = $? == -1 ? 127 : $? >> 8;
  my $read = sub { local $/; open(my $f, "<", shift) or return ""; my $t = <$f>; close $f; $t // "" };
  my $resp = join("\n", $code, unpack("H*", $read->("$base.out")), unpack("H*", $read->("$base.err"))) . "\n";
  print $c "HTTP/1.0 200 OK\r\nContent-Length: " . length($resp) . "\r\n\r\n" . $resp;
  close $c; unlink "$base.in", "$base.out", "$base.err";
}
"#;

pub const PYTHON: &str = r#"import http.server, subprocess, sys
port, cmd = int(sys.argv[1]), sys.argv[2]
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length", 0))).decode().split("\n")
        argc = int(body[0] or 0)
        args = [bytes.fromhex(a).decode(errors="replace") for a in body[1:1 + argc]]
        stdin = bytes.fromhex(body[1 + argc] if len(body) > 1 + argc else "")
        p = subprocess.run(["sh", "-c", cmd + ' "$@"', "sh", *args], input=stdin, capture_output=True)
        out = f"{p.returncode}\n{p.stdout.hex()}\n{p.stderr.hex()}\n".encode()
        self.send_response(200); self.send_header("content-length", str(len(out))); self.end_headers(); self.wfile.write(out)
    def log_message(self, *a): pass
print("attestmr cli bridge listening", flush=True)
http.server.ThreadingHTTPServer(("0.0.0.0", port), H).serve_forever()
"#;

/// Router for `php -S`; the command comes from the environment.
pub const PHP: &str = r#"<?php
$l = explode("\n", file_get_contents("php://input"));
$argc = (int)($l[0] ?? 0);
$args = array_map(fn($a) => escapeshellarg(hex2bin($a)), array_slice($l, 1, $argc));
$in = hex2bin($l[1 + $argc] ?? "") ?: "";
$p = proc_open(getenv("ATTESTMR_CLI_COMMAND") . " " . implode(" ", $args), [["pipe", "r"], ["pipe", "w"], ["pipe", "w"]], $pipes);
fwrite($pipes[0], $in); fclose($pipes[0]);
$out = stream_get_contents($pipes[1]); $err = stream_get_contents($pipes[2]);
$code = proc_close($p);
echo $code, "\n", bin2hex($out), "\n", bin2hex($err), "\n";
"#;

/// The service command: the app's own server (if any) in the background,
/// then whichever bridge the image can run.
pub fn service_command(serve: Option<&str>, cli: &str) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut s = String::new();
    if let Some(serve) = serve {
        s.push_str(&format!("( {serve} ) &\n"));
    }
    s.push_str(&format!(
        "if command -v perl >/dev/null 2>&1; then exec perl /work/.attestmr_bridge.pl {PORT} {c}\n\
         elif command -v python3 >/dev/null 2>&1; then exec python3 /work/.attestmr_bridge.py {PORT} {c}\n\
         elif command -v php >/dev/null 2>&1; then ATTESTMR_CLI_COMMAND={c} exec php -S 0.0.0.0:{PORT} /work/.attestmr_bridge.php\n\
         else echo 'attestmr: no perl, python3 or php in this image to run the CLI bridge' >&2; wait; fi\n",
        c = q(cli)
    ));
    s
}

pub fn write_scripts(work: &std::path::Path) -> std::io::Result<()> {
    std::fs::write(work.join(".attestmr_bridge.pl"), PERL)?;
    std::fs::write(work.join(".attestmr_bridge.py"), PYTHON)?;
    std::fs::write(work.join(".attestmr_bridge.php"), PHP)
}
