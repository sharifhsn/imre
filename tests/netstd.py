"""Compare natively compiled networking standard-library fixtures with CPython.

Each fixture in tests/fixtures/netstd is compiled without the object runtime, run,
and its stdout and exit status are compared with CPython's. Fixtures that talk to a
peer receive the address of a loopback server started here as arguments.

A fixture can state more in comment lines:
    # stderr-last: PREFIX   the program ends with an uncaught exception: CPython's and
                            the native program's last stderr line both start with PREFIX
                            (the exception type and the start of its message)
    # stderr-has: TEXT      both stderr streams contain TEXT
    # rlimit-nofile: N      run the program with at most N open descriptors
A TLS peer also fails the fixture when it sees cleartext on a connection after TLS.
"""
import argparse
from contextlib import ExitStack, contextmanager
from pathlib import Path
import re
import resource
import socket
import ssl
import subprocess
import sys
import tempfile
import threading


FIXTURES = Path(__file__).parent / "fixtures/netstd"
TIMEOUT = 60


def serve(listener, respond):
    """Answer connections on a daemon thread until the listener closes."""
    def loop():
        while True:
            try:
                peer, _ = listener.accept()
            except OSError:
                return
            with peer:
                try:
                    peer.settimeout(TIMEOUT)
                    respond(peer)
                except OSError:
                    pass
    threading.Thread(target=loop, daemon=True).start()


def http_exchange(peer):
    """Read one request head and answer with a fixed HTTP/1.1 response."""
    head = b""
    while b"\r\n\r\n" not in head:
        chunk = peer.recv(4096)
        if not chunk:
            return
        head += chunk
    line = head.split(b"\r\n", 1)[0]
    body = b"hello from " + line + b"\n"
    peer.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n" % len(body) + body)


def read_http_request(reader):
    """One request from a buffered reader: (method, path, version, header lines, body)."""
    line = reader.readline()
    if not line:
        return None
    method, path, version = line.decode("latin-1").split()
    headers = []
    while True:
        header = reader.readline()
        if header in (b"\r\n", b"\n", b""):
            break
        headers.append(header.decode("latin-1").rstrip("\r\n"))
    fields = {h.split(":", 1)[0].lower(): h.split(":", 1)[1].strip() for h in headers if ":" in h}
    body = b""
    if fields.get("transfer-encoding", "").lower() == "chunked":
        while True:
            size = int(reader.readline().split(b";")[0], 16)
            if size == 0:
                while reader.readline() not in (b"\r\n", b"\n", b""):
                    pass
                break
            body += reader.read(size)
            reader.read(2)
    elif "content-length" in fields:
        body = reader.read(int(fields["content-length"]))
    return method, path, version, headers, body


def http_peer_exchange(peer):
    """Answer the requests of one connection; the path selects the shape of the response."""
    reader = peer.makefile("rb")
    while True:
        request = read_http_request(reader)
        if request is None:
            return
        method, path, version, headers, body = request

        def fixed(payload, status="200 OK", extra=b"", protocol=b"HTTP/1.1"):
            head = (protocol + b" " + status.encode() + b"\r\nContent-Length: %d\r\n" % len(payload)
                    + extra + b"\r\n")
            peer.sendall(head + (b"" if method == "HEAD" else payload))

        if path == "/hello":
            fixed(b"hello " + method.encode() + b" " + path.encode(),
                  extra=b"Content-Type: text/plain\r\nX-Peer: one\r\nX-Peer: two\r\n")
        elif path == "/echo":
            # The request as received, so a fixture can print what was on the wire.
            lines = [method + " " + path + " " + version] + headers + ["", body.decode("latin-1")]
            fixed("\n".join(lines).encode("latin-1"))
        elif path == "/chunked":
            peer.sendall(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n"
                         b"5\r\nhello\r\n7;ext=1\r\n, world\r\n1\r\n!\r\n0\r\nTrailer: gone\r\n\r\n")
        elif path == "/chunked-lines":
            peer.sendall(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n"
                         b"6\r\none\ntw\r\n9\r\no\nthree\nf\r\n3\r\nour\r\n0\r\n\r\n")
        elif path == "/close":
            peer.sendall(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nuntil the end")
            return
        elif path == "/continue":
            peer.sendall(b"HTTP/1.1 100 Continue\r\nX-Skipped: yes\r\n\r\n")
            fixed(b"after continue")
        elif path == "/nocontent":
            peer.sendall(b"HTTP/1.1 204 No Content\r\nX-Empty: 1\r\n\r\n")
        elif path == "/http10":
            fixed(b"old protocol", protocol=b"HTTP/1.0")
            return
        elif path == "/http10-keepalive":
            fixed(b"old but kept", protocol=b"HTTP/1.0", extra=b"Connection: Keep-Alive\r\n")
        elif path == "/bad":
            peer.sendall(b"garbage in the status line\r\n\r\n")
            return
        elif path == "/badcode":
            peer.sendall(b"HTTP/1.1 99 Low\r\n\r\n")
            return
        elif path == "/http2":
            peer.sendall(b"HTTP/2.0 200 OK\r\n\r\n")
            return
        elif path == "/drop":
            return
        elif path == "/short":
            peer.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nfour")
            return
        elif path == "/short-chunk":
            peer.sendall(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\nA\r\nabc")
            return
        elif path == "/bad-chunk":
            peer.sendall(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\nzz\r\n")
            return
        elif path == "/headers":
            fixed(b"ok", extra=b"Set-Cookie: a=1\r\nSet-Cookie: b=2\r\nX-Folded: first\r\n\tsecond\r\n  third\r\n"
                              b"X-Latin: caf\xe9\r\nX-Empty:\r\nx-lower: v\r\n")
        elif path == "/multipart":
            fixed(b"ok", extra=b"Content-Type: multipart/form-data; boundary=xyz\r\n")
        elif path == "/multipart-noboundary":
            fixed(b"ok", extra=b"Content-Type: multipart/mixed\r\n")
        elif path == "/defect":
            peer.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nnot a header line\r\nX-After: lost\r\n\r\nok")
            return
        elif path == "/lines":
            fixed(b"first line\nsecond line\nlast")
        elif path == "/big":
            fixed(bytes(range(256)) * (3 * 4096 + 1))
        elif path == "/reasonless":
            peer.sendall(b"HTTP/1.1 200\r\nContent-Length: 2\r\n\r\nok")
        elif path == "/notfound":
            fixed(b"missing", status="404 Not Found")
        else:
            fixed(b"unknown path", status="500 Internal Server Error")


def serve_each(listener, respond, wrap=None):
    """Answer every connection on its own daemon thread until the listener closes."""
    def handle(peer):
        try:
            if wrap is not None:
                peer = wrap(peer)
            with peer:
                peer.settimeout(TIMEOUT)
                respond(peer)
        except (OSError, ValueError):
            pass

    def loop():
        while True:
            try:
                peer, _ = listener.accept()
            except OSError:
                return
            threading.Thread(target=handle, args=(peer,), daemon=True).start()
    threading.Thread(target=loop, daemon=True).start()


@contextmanager
def listening(family, address):
    listener = socket.socket(family, socket.SOCK_STREAM)
    try:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(address)
        listener.listen()
        yield listener
    finally:
        listener.close()


@contextmanager
def loopback_http():
    """Arguments: the IPv4 port, then the IPv6 port (0 when ::1 is unavailable)."""
    with ExitStack() as stack:
        v4 = stack.enter_context(listening(socket.AF_INET, ("127.0.0.1", 0)))
        serve(v4, http_exchange)
        ports = [v4.getsockname()[1], 0]
        try:
            v6 = stack.enter_context(listening(socket.AF_INET6, ("::1", 0)))
        except OSError:
            pass
        else:
            serve(v6, http_exchange)
            ports[1] = v6.getsockname()[1]
        yield [str(port) for port in ports]


@contextmanager
def http_peer():
    """Arguments: the port of an HTTP/1.1 server (see http_peer_exchange)."""
    with listening(socket.AF_INET, ("127.0.0.1", 0)) as listener:
        serve_each(listener, http_peer_exchange)
        yield [str(listener.getsockname()[1])]


def make_certificate(directory, name):
    """A throwaway self-signed certificate for "localhost": (certificate, key)."""
    cert, key = Path(directory) / f"{name}-cert.pem", Path(directory) / f"{name}-key.pem"
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
         "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost",
         "-addext", "basicConstraints=critical,CA:FALSE",
         "-addext", "keyUsage=critical,digitalSignature,keyEncipherment",
         "-addext", "extendedKeyUsage=serverAuth",
         "-keyout", key, "-out", cert],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return cert, key


@contextmanager
def https_peer():
    """Arguments: the port of the same HTTP server behind TLS for "localhost", its
    certificate, and an unrelated certificate."""
    with tempfile.TemporaryDirectory(prefix="imre-netstd-peer-") as directory:
        cert, key = make_certificate(directory, "peer")
        other, _ = make_certificate(directory, "other")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, key)
        with listening(socket.AF_INET, ("127.0.0.1", 0)) as listener:
            serve_each(listener, http_peer_exchange,
                       wrap=lambda peer: context.wrap_socket(peer, server_side=True))
            yield [str(listener.getsockname()[1]), str(cert), str(other)]


class TlsPeer:
    """A TLS server for "localhost" with a throwaway self-signed certificate.

    After the handshake a connection is held open: application data is read and
    discarded, nothing is sent, and a close_notify is not answered. Bytes that
    arrive on the TCP connection after the TLS session ended are cleartext the
    client must never have sent; they are kept in `reports`.
    """

    def __init__(self, directory):
        self.reports = []
        self.threads = []
        self.cafile, key = make_certificate(directory, "peer")
        self.other_cafile, _ = make_certificate(directory, "other")
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.context.load_cert_chain(self.cafile, key)
        self.listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen(128)
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            try:
                conn, _ = self.listener.accept()
            except OSError:
                return
            thread = threading.Thread(target=self.hold, args=(conn,), daemon=True)
            self.threads.append(thread)
            thread.start()

    def hold(self, conn):
        raw = conn.dup()
        try:
            try:
                tls = self.context.wrap_socket(conn, server_side=True)
            except OSError:
                conn.close()
                return
            try:
                while tls.recv(4096):
                    pass
            except OSError:
                pass
            raw.settimeout(3)
            try:
                late = raw.recv(4096)
            except OSError:
                late = b""
            if late:
                self.reports.append(late)
            tls.close()
        finally:
            raw.close()

    def settle(self):
        """Wait for the connections of the last run to end; return what they reported."""
        threads, self.threads = self.threads, []
        for thread in threads:
            thread.join(TIMEOUT)
        reports, self.reports = self.reports, []
        return reports

    def arguments(self):
        return [str(self.listener.getsockname()[1]), str(self.cafile), str(self.other_cafile)]


ACTIVE_PEERS = []


@contextmanager
def tls_peer():
    """Arguments: the port, the server's certificate, and an unrelated certificate."""
    with tempfile.TemporaryDirectory(prefix="imre-netstd-peer-") as directory:
        peer = TlsPeer(directory)
        ACTIVE_PEERS.append(peer)
        try:
            yield peer.arguments()
        finally:
            ACTIVE_PEERS.remove(peer)
            peer.listener.close()


def cleartext_seen():
    return [report for peer in ACTIVE_PEERS for report in peer.settle()]


@contextmanager
def no_peer():
    yield []


# Fixtures named here receive the arguments their context yields.
PEERS = {
    "sockets": loopback_http,
    "http_client": http_peer,
    "http_client_subclass": http_peer,
    "http_client_tls": https_peer,
    "http_client_wrapped_response": http_peer,
    "tls_unwrap_failure": tls_peer,
    "tls_wrapped_object": tls_peer,
    "tls_errors": tls_peer,
    "tls_recv_interrupted": tls_peer,
    "tls_unclosed_sockets": tls_peer,
}

# Fixtures named here talk to a public host and are skipped when it is unreachable.
REMOTE = {
    "tls": ("example.com", 443),
}


def reachable(address):
    try:
        socket.create_connection(address, 10).close()
    except OSError:
        return False
    return True


def directives(source, name):
    return re.findall(rf"^# {name}: (.*)$", source.read_text(), re.M)


def run(command, cwd, nofile=None):
    def limit():
        resource.setrlimit(resource.RLIMIT_NOFILE, (nofile, nofile))
    result = subprocess.run(command, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                            timeout=TIMEOUT, preexec_fn=limit if nofile else None)
    return result.returncode, result.stdout, result.stderr


def last_line(stderr):
    lines = [line for line in stderr.decode(errors="replace").splitlines() if line.strip()]
    return lines[-1] if lines else ""


def stderr_problem(source, stderr):
    """Why this stderr does not meet the fixture's directives, or None."""
    for prefix in directives(source, "stderr-last"):
        if not last_line(stderr).startswith(prefix):
            return f"last stderr line {last_line(stderr)!r} does not start with {prefix!r}"
    for text in directives(source, "stderr-has"):
        if text not in stderr.decode(errors="replace"):
            return f"stderr lacks {text!r}"
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--opt-levels", nargs="+", default=["0", "3"])
    parser.add_argument("--only", nargs="+", help="fixture names to run")
    parser.add_argument("--tmpdir", type=Path, help="parent of the scratch directory")
    args = parser.parse_args()
    sources = sorted(p.resolve() for p in FIXTURES.glob("*.py"))
    if args.only:
        sources = [p for p in sources if p.stem in args.only]
        assert len(sources) == len(set(args.only)), "unknown fixture name"
    failures = []
    skipped = []
    with tempfile.TemporaryDirectory(prefix="imre-netstd-", dir=args.tmpdir) as directory:
        for source in sources:
            remote = REMOTE.get(source.stem)
            if remote and not reachable(remote):
                skipped.append(source.stem)
                print(f"skip {source.stem}: {remote[0]}:{remote[1]} is unreachable", flush=True)
                continue
            nofile = next(map(int, directives(source, "rlimit-nofile")), None)
            with PEERS.get(source.stem, no_peer)() as arguments:
                code, expected, error = run([args.python, "-E", source, *arguments], directory, nofile)
                fails = bool(directives(source, "stderr-last"))
                assert (code != 0) == fails and stderr_problem(source, error) is None, (
                    f"CPython exit {code} for {source.name}: {stderr_problem(source, error)}\n"
                    f"{error.decode(errors='replace')}")
                assert not cleartext_seen(), f"{source.name} sends cleartext under CPython"
                for opt in args.opt_levels:
                    binary = Path(directory) / f"{source.stem}-O{opt}"
                    build = subprocess.run(
                        [args.compiler.resolve(), "build", source, "--no-cache", "--runtime",
                         args.runtime.resolve(), "--clang", args.clang, "--opt-level", opt, "-o", binary],
                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=600)
                    label = f"{source.stem} -O{opt}"
                    if build.returncode != 0:
                        failures.append(label)
                        print(f"FAIL {label}: build\n{build.stdout.decode(errors='replace')}", flush=True)
                        continue
                    actual = run([binary, *arguments], directory, nofile)
                    problem = stderr_problem(source, actual[2])
                    leaked = cleartext_seen()
                    if leaked:
                        problem = f"the TLS peer received cleartext: {leaked!r}"
                    if actual[:2] != (code, expected) or problem:
                        failures.append(label)
                        print(f"FAIL {label}: exit {actual[0]} (CPython {code}); {problem}\n"
                              f"--- native\n{actual[1].decode(errors='replace')}"
                              f"--- CPython\n{expected.decode(errors='replace')}"
                              f"--- native stderr\n{actual[2].decode(errors='replace')}", flush=True)
                    else:
                        print(f"ok   {label}", flush=True)
    assert not failures, f"{len(failures)} failed: {', '.join(failures)}"
    print(f"netstd: {len(sources) - len(skipped)} fixtures match CPython, {len(skipped)} skipped")


if __name__ == "__main__":
    main()
