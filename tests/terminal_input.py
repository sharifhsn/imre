"""Check native terminal input against isolated CPython pipes and pseudo-terminals."""

import argparse
import fcntl
import os
from pathlib import Path
import pty
import select
import subprocess
import sys
import tempfile
import termios
import time

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "terminal_input"
SAMPLE = "a雪b\n".encode()
PIPES = {
    "default": SAMPLE,
    "keyword": SAMPLE,
    "empty": b"\n",
    "eof": b"",
    "partial": b"last line",
    "mask": SAMPLE,
    "stream": SAMPLE,
    "order": b"first\n" + SAMPLE + b"last\n",
    "invalid": b"",
    "nonascii": b"",
    "control": b"",
    "error": b"",
    "parent": b"",
}
TERMINALS = {
    "default": SAMPLE,
    "explicit": SAMPLE,
    "empty": b"\n",
    "eof": b"\x04",
    "stream": SAMPLE,
    "masked": "az\x7f雪b\n".encode(),
    "interrupt": b"\x03",
}


REJECTED = {
    "number_prompt": "import getpass\ngetpass.getpass(1)\n",
    "stream": "import getpass\ngetpass.getpass(stream=3)\n",
    "echo_type": "import getpass\ngetpass.getpass(echo_char=3)\n",
    "keyword_only": 'import getpass\ngetpass.getpass("ask", None, "*")\n',
    "unknown": 'import getpass\ngetpass.getpass(mask="*")\n',
    "duplicate": 'from getpass import getpass\ngetpass("ask", prompt="other")\n',
    "local_reassignment": "def read() -> str:\n    import getpass\n    getpass = 3\n    return getpass.getpass()\nprint(read())\n",
    "early_read": "def read() -> str:\n    result = getpass.getpass()\n    import getpass\n    return result\nprint(read())\n",
    "shadow": "def read(getpass: int) -> str:\n    return getpass.getpass()\nprint(read(1))\n",
}


def acquire_terminal():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def pipe_run(command, case):
    p = subprocess.run(
        [*command, case],
        input=PIPES[case],
        capture_output=True,
        start_new_session=True,
        timeout=10,
    )
    assert p.returncode == 0, (case, p)
    return p.stdout, p.stderr


def terminal_run(command, case, controlling):
    # Every child owns a new session. It can only read synthetic data from
    # this pty, and any signal from the line discipline stays in that session.
    master, slave = pty.openpty()
    try:
        before = termios.tcgetattr(slave)
        assert before[3] & termios.ECHO and before[3] & termios.ICANON
        from_tty = controlling and case != "stream"
        with subprocess.Popen(
            [*command, case],
            stdin=slave,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            preexec_fn=acquire_terminal if controlling else os.setsid,
        ) as child:
            try:
                fd = master if from_tty else child.stderr.fileno()
                prompt = b"Password: " if case == "default" else b"ask> "
                output = bytearray()
                deadline = time.monotonic() + 10
                while not output.endswith(prompt):
                    delay = deadline - time.monotonic()
                    assert delay > 0 and select.select([fd], [], [], delay)[0], (
                        case,
                        output,
                    )
                    chunk = os.read(fd, 4096)
                    assert chunk, (case, child.poll(), output)
                    output.extend(chunk)
                assert bytes(output) == prompt, (case, output)
                active = termios.tcgetattr(slave)[3]
                assert not active & termios.ECHO, case
                assert bool(active & termios.ICANON) == (case != "masked"), case
                data = TERMINALS[case]
                assert os.write(master, data) == len(data)
                stdout, stderr = child.communicate(timeout=10)
                assert child.returncode == 0, (case, stdout, stderr)
                while select.select([master], [], [], 0)[0]:
                    chunk = os.read(master, 4096)
                    assert chunk
                    output.extend(chunk)
                assert termios.tcgetattr(slave) == before, case
                assert "雪".encode() not in output + stderr, case
                return stdout, stderr, bytes(output)
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()
    finally:
        os.close(slave)
        os.close(master)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--opt-levels", nargs="+", default=["0", "3"])
    parser.add_argument("--sanitize", action="store_true")
    parser.add_argument("--python", default=sys.executable)
    args = parser.parse_args()
    if sys.flags.optimize:
        parser.error("validation requires assertions")
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-terminal-") as directory:
        for name in ("pipe", "tty"):
            source = FIXTURES / (name + ".py")
            reference = [args.python, "-IB", str(source)]
            cases = (
                [("pipe", c) for c in PIPES]
                if name == "pipe"
                else [
                    (kind, c)
                    for kind in ("controlling", "stdin")
                    for c in TERMINALS
                    if not (kind == "stdin" and c == "interrupt")
                ]
            )

            def execute(command, kind, case):
                if kind == "pipe":
                    return pipe_run(command, case)
                return terminal_run(command, case, kind == "controlling")

            expected = {(k, c): execute(reference, k, c) for k, c in cases}
            print("CPython", name, len(expected), "cases", flush=True)
            for level in args.opt_levels:
                binary = Path(directory) / f"{name}-{level}"
                cmd = [
                    args.compiler.resolve(),
                    "build",
                    source,
                    "-o",
                    binary,
                    "--runtime",
                    args.runtime.resolve(),
                    "--clang",
                    args.clang,
                    "--opt-level",
                    level,
                ]
                if args.sanitize:
                    cmd.append("--sanitize")
                subprocess.run(cmd, timeout=120, check=True)
                for key, wanted in expected.items():
                    got = execute([binary], *key)
                    assert got == wanted, (key, level, got, wanted)
                    checks += 1
                print(name, level, len(expected), "verified", flush=True)
        for label, source in REJECTED.items():
            path = Path(directory) / (label + ".py")
            path.write_text(source)
            for flags in ([], ["--reachable-only"]):
                p = subprocess.run(
                    [args.compiler.resolve(), "check", path, *flags],
                    capture_output=True,
                    timeout=60,
                )
                assert p.returncode == 1 and p.stderr and b"panicked" not in p.stderr, (
                    label,
                    p,
                )
                checks += 1
    print(f"Passed {checks} terminal checks")


if __name__ == "__main__":
    main()
