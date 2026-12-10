"""Compare typed and boxed TCPServer programs with real CPython sockets."""
import argparse
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


FIXTURES = Path(__file__).resolve().parent / "fixtures/socketserver"
REJECT = {
    "registered_factory_unknown_keyword": (
        "from socketserver import TCPServer\n"
        "calls = bytearray()\n"
        "def handler(request, address, server): calls.append(1)\n"
        'TCPServer(("127.0.0.1", 0), handler, bind_and_activate=False, extra=True)\n',
        "unknown-argument",
    ),
    "runtime_server_keeps_argument_checks": (
        "from socketserver import ThreadingTCPServer\n"
        "def identity(value: int) -> int: return value\n"
        "class Derived(ThreadingTCPServer): pass\n"
        "identity('wrong')\n",
        "runtime_server_keeps_argument_checks.py:4:10: Imre: expected int, got str",
    ),
    "runtime_server_value_keeps_argument_checks": (
        "from socketserver import ThreadingTCPServer\n"
        "def identity(value: int) -> int: return value\n"
        "print(ThreadingTCPServer)\n"
        "identity('wrong')\n",
        "expected int, got str",
    ),
    "timed_listener_subclass": (
        "from socketserver import TCPServer, BaseRequestHandler\n"
        "class Timed(TCPServer):\n"
        "    timeout = 0\n"
        'with Timed(("127.0.0.1", 0), BaseRequestHandler) as server:\n'
        "    server.handle_request()\n",
        "record overrides must have a common result layout",
    ),
    "class_data_is_not_an_instance_field": (
        "class Partial:\n"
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

STRICT_INITIALIZERS = {"class_data_is_not_an_instance_field", "unsafe_initializer"}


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
    threaded = FIXTURES.parent / "boxed_threading_tcp_server.py"
    threaded_output = observe([args.python, "-E", threaded])
    with tempfile.TemporaryDirectory(prefix="imre-socketserver-") as tmp:
        root = Path(tmp)
        for name, (source, message) in REJECT.items():
            path = root / (name + ".py")
            path.write_text(source)
            # Without --strict an initializer may leave a field unbound: a read of it raises.
            strict = ["--strict"] if name in STRICT_INITIALIZERS else []
            p = subprocess.run([compiler, "check", *strict, path], capture_output=True, text=True, timeout=60)
            assert p.returncode == 1 and message in p.stderr, (name, p)
        timed = root / "timed_listener.py"
        timed.write_text(TIMED_LISTENER)
        assert observe([args.python, "-E", timed]) == b"timed out\n"
        failure = root / "checked_error.py"
        failure.write_text(CHECKED_ERROR)
        check_handler_error([args.python, "-E", failure], failure)

        for fixture in (threaded, FIXTURES.parent / "boxed_socketserver_source.py"):
            shutil.copyfile(fixture, root / fixture.name)
        imported = root / "import_servers.py"
        imported.write_text(
            "import boxed_threading_tcp_server\n"
            "from boxed_socketserver_source import current\n"
            "current()\n"
        )
        imported_output = observe([args.python, "-E", imported])

        def build(source, level):
            binary = root / source.stem
            subprocess.run([compiler, "build", source, "--no-cache", "--runtime", args.runtime.resolve(),
                            "--clang", args.clang, "--opt-level", level, "-o", binary], check=True, timeout=180)
            return binary

        threaded_entry = root / "threaded_server.py"
        threaded_entry.write_text("import boxed_threading_tcp_server\n")
        for level in args.opt_levels:
            assert observe([build(imported, level)]) == imported_output
            assert observe([build(threaded_entry, level)]) == threaded_output
            check_handler_error([build(failure, level)], failure)
            timed_binary = build(timed, level)
            assert observe([timed_binary]) == b"socketserver listener timeout only supports None\n"
            for source, expected in oracles.items():
                assert observe([build(source, level)]) == expected, source
            print(f"O{level}: TCP handler identity, dispatch, stream data, EOF and descriptor cleanup match CPython")


if __name__ == "__main__":
    main()
