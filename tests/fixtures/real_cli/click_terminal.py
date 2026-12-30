"""Exercise the installed Click terminal policy and nested stream unwrapping."""

import io
import sys

from click._compat import (
    _FixupStream,
    _NonClosingTextIOWrapper,
    _is_jupyter_kernel_output,
    isatty,
    should_strip_ansi,
)


def main(case: str) -> None:
    if case == "default":
        print(should_strip_ansi())
    elif case == "stdin":
        print(should_strip_ansi(sys.stdin), isatty(sys.stdin))
    elif case == "stdout":
        print(should_strip_ansi(sys.stdout), isatty(sys.stdout))
    elif case == "stderr":
        print(should_strip_ansi(sys.stderr), isatty(sys.stderr))
    elif case == "memory":
        print(should_strip_ansi(io.StringIO()), should_strip_ansi(io.BytesIO()))
    elif case == "closed":
        closed = io.BytesIO()
        closed.close()
        print(should_strip_ansi(closed), isatty(closed))
    elif case == "color":
        print(should_strip_ansi(None, True), should_strip_ansi(None, False))
        print(
            should_strip_ansi(io.StringIO(), False),
            should_strip_ansi(io.BytesIO(), True),
        )
    elif case == "reader":
        with open("source.py", "rb") as reader:
            print(isatty(reader), should_strip_ansi(reader))
    elif case == "fixup":
        buffer = io.BytesIO(b"data")
        print(_is_jupyter_kernel_output(_FixupStream(buffer)))
        print(buffer.tell())
    elif case == "wrapper":
        raw = io.BytesIO(b"data")
        wrapper = _NonClosingTextIOWrapper(raw, "utf-8", None)
        print(_is_jupyter_kernel_output(wrapper), wrapper.isatty())
        print(raw.tell(), raw.closed)


main(sys.argv[1])
