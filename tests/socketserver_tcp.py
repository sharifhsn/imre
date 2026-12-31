"""Compare typed TCPServer programs with real CPython sockets."""
import argparse
from pathlib import Path
import subprocess
import sys
import tempfile


FIXTURES = Path(__file__).resolve().parent / "fixtures/socketserver"
REJECT = {
    "timed_listener_subclass": (
        "from socketserver import TCPServer, BaseRequestHandler\n"
        "class Timed(TCPServer):\n"
        "    timeout = 0\n"
        'with Timed(("127.0.0.1", 0), BaseRequestHandler) as server:\n'
        "    server.handle_request()\n",
        "record overrides must have a common result layout",
    ),
    # Slots must be initialized before publishing the receiver. The
    # plain case in fixtures/socketserver/missing_instance_field.py
    # checks the runtime presence bit for an unwritten annotation.
    "class_data_is_not_an_instance_field": (
        "class Partial:\n"
        "    __slots__ = ('value',)\n"
        "    shared = True\n"
        "    value: int\n"
        "    def __init__(self) -> None:\n"
        "        inspect(self)\n"
        "def inspect(record: Partial) -> None:\n"
        "    print(record.value)\n"
        "Partial()\n",
        "initialize all instance fields before passing self to a callback",
    ),
    "unsafe_initializer": (
        "from socketserver import BaseRequestHandler, TCPServer\n"
        "import socket\n"
        "class Unsafe(BaseRequestHandler):\n"
        "    flag: bool\n"
        "    def __init__(self, request: socket.socket, address: tuple[str, int], server: TCPServer) -> None:\n"
        "        super().__init__(request, address, server)\n"
        "        self.flag = True\n"
        "    def handle(self) -> None:\n"
        "        print(self.flag)\n",
        "initialize subclass fields before calling a base initializer",
    ),
    "wrong_factory": (
        "from socketserver import BaseRequestHandler, TCPServer\n"
        "from socket import socket\n"
        "class Wrong(BaseRequestHandler):\n"
        "    def __init__(self, request: socket, address: tuple[str, int], server: TCPServer, extra: int) -> None:\n"
        "        super().__init__(request, address, server)\n"
        'TCPServer(("127.0.0.1", 0), Wrong)\n',
        "subclass initializer does not match the factory signature",
    ),
}


TIMED_LISTENER = """from socketserver import TCPServer, BaseRequestHandler
with TCPServer(("127.0.0.1", 0), BaseRequestHandler) as server:
    server.timeout = 0
    try:
        server.handle_request()
        print("timed out")
    except NotImplementedError as error:
        print(str(error))
"""


CHECKED_ERROR = """import socket
from socketserver import BaseRequestHandler, TCPServer

class Fails(BaseRequestHandler):
    def handle(self) -> None:
        raise ValueError("checked request")

with TCPServer(("127.0.0.1", 0), Fails) as server:
    with socket.socket() as peer:
        peer.connect(server.server_address)
        server.handle_request()
        assert peer.recv(1) == b""
        print("closed")
    server.handle_error(server.socket, server.server_address)
"""
CHECKED_ERROR_LINE = 6


def check_handler_error(command, source):
    result = subprocess.run(command, capture_output=True, timeout=25, check=True)
    assert result.stdout == b"closed\n", result
    location = f'File "{source}", line {CHECKED_ERROR_LINE}'.encode()
    for expected in (b"Traceback (most recent call last):", location,
                     b"ValueError: checked request\n", b"NoneType: None\n"):
        assert expected in result.stderr, (expected, result.stderr)


def observe(command):
    p = subprocess.run(command, capture_output=True, timeout=25)
    if p.returncode or p.stderr:
        raise AssertionError((command, p.returncode, p.stdout, p.stderr))
    return p.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--opt-levels", nargs="+", default=["0", "3"])
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    oracles = {source: observe([args.python, "-E", source]) for source in sorted(FIXTURES.glob("*.py"))}
    with tempfile.TemporaryDirectory(prefix="imre-socketserver-") as tmp:
        root = Path(tmp)
        for name, (source, message) in REJECT.items():
            path = root / (name + ".py")
            path.write_text(source)
            p = subprocess.run([compiler, "check", path], capture_output=True, text=True, timeout=60)
            assert p.returncode == 1 and message in p.stderr, (name, p)
        timed = root / "timed_listener.py"
        timed.write_text(TIMED_LISTENER)
        assert observe([args.python, "-E", timed]) == b"timed out\n"
        failure = root / "checked_error.py"
        failure.write_text(CHECKED_ERROR)
        check_handler_error([args.python, "-E", failure], failure)

        def build(source, level):
            binary = root / source.stem
            subprocess.run([compiler, "build", source, "--no-cache", "--runtime", args.runtime.resolve(),
                            "--clang", args.clang, "--opt-level", level, "-o", binary], check=True, timeout=180)
            return binary

        for level in args.opt_levels:
            check_handler_error([build(failure, level)], failure)
            timed_binary = build(timed, level)
            assert observe([timed_binary]) == b"socketserver listener timeout only supports None\n"
            for source, expected in oracles.items():
                assert observe([build(source, level)]) == expected, source
            print(f"O{level}: TCP handler identity, dispatch, stream data, EOF and descriptor cleanup match CPython")


if __name__ == "__main__":
    main()
