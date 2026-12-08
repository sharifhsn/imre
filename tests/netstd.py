"""Compare natively compiled networking standard-library fixtures with CPython.

Each fixture in tests/fixtures/netstd is compiled without the object runtime, run,
and its stdout and exit status are compared with CPython's. Fixtures that talk to a
peer receive the address of a loopback server started here as arguments.
"""
import argparse
from contextlib import ExitStack, contextmanager
from pathlib import Path
import socket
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
def no_peer():
    yield []


# Fixtures named here receive the arguments their context yields.
PEERS = {
    "sockets": loopback_http,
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


def run(command, cwd):
    result = subprocess.run(command, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=TIMEOUT)
    return result.returncode, result.stdout, result.stderr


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
            with PEERS.get(source.stem, no_peer)() as arguments:
                code, expected, error = run([args.python, "-E", source, *arguments], directory)
                assert code == 0, f"CPython failed {source.name}:\n{error.decode(errors='replace')}"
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
                    actual = run([binary, *arguments], directory)
                    if actual[:2] != (0, expected):
                        failures.append(label)
                        print(f"FAIL {label}: exit {actual[0]}\n--- native\n{actual[1].decode(errors='replace')}"
                              f"--- CPython\n{expected.decode(errors='replace')}"
                              f"--- native stderr\n{actual[2].decode(errors='replace')}", flush=True)
                    else:
                        print(f"ok   {label}", flush=True)
    assert not failures, f"{len(failures)} failed: {', '.join(failures)}"
    print(f"netstd: {len(sources) - len(skipped)} fixtures match CPython, {len(skipped)} skipped")


if __name__ == "__main__":
    main()
