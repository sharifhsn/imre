"""Exercise both binary probes on real and in-memory streams."""

import io
import sys
from typing import Any, IO

from click._compat import _is_binary_reader, _is_binary_writer


def inspect(stream: IO[Any]) -> None:
    print(_is_binary_reader(stream), _is_binary_reader(stream, True))
    print(_is_binary_writer(stream), _is_binary_writer(stream, True))


def exercise(case: str) -> None:
    if case == "text":
        text = io.StringIO("é猫")
        inspect(text)
        print(text.read())
        text.close()
        inspect(text)
    elif case == "bytes":
        raw = io.BytesIO(b"\x00abc")
        inspect(raw)
        print(raw.read())
        raw.close()
        inspect(raw)
    elif case == "wrapper":
        wrapped = io.TextIOWrapper(io.BytesIO("é猫".encode()), encoding="utf-8")
        inspect(wrapped)
        print(wrapped.read())
        wrapped.close()
        inspect(wrapped)
    elif case == "read-text":
        with open("source.py", "r", encoding="utf-8") as source:
            inspect(source)
            print(repr(source.read(2)), repr(source.readline()), repr(source.read()))
    elif case == "read-bytes":
        with open("source.py", "rb") as binary:
            inspect(binary)
            print(binary.read())
    elif case == "write-text":
        with open("source.py", "w", encoding="utf-8") as target:
            inspect(target)
            print(target.write("café"))
    elif case == "write-bytes":
        with open("source.py", "wb") as out:
            inspect(out)
            print(out.write(b"\x00bytes"))
    elif case == "stdin":
        inspect(sys.stdin)
        print(repr(sys.stdin.read(2)), repr(sys.stdin.readline()), repr(sys.stdin.read()))
    elif case == "stdout":
        output = sys.stdout
        if output is not None:
            inspect(output)
    elif case == "stderr":
        inspect(sys.stderr)
    else:
        raise RuntimeError("unknown stream case")


exercise(sys.argv[1])
