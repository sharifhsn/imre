"""Drive Click's echo through normal Python imports."""

import io
import sys

from click.utils import echo


def main(case: str) -> None:
    if case == "default":
        echo()
    elif case == "empty":
        echo("", nl=False)
    elif case == "unicode":
        echo("héλlo, 世界")
    elif case == "err":
        echo("warning", err=True)
    elif case == "mixed":
        echo("first", nl=False)
        echo(b"\x00\xff", nl=False)
        echo("last")
    elif case == "bytes":
        echo(b"binary\x00\xff")
    elif case == "array":
        data = bytearray(b"mutable")
        echo(data)
        print(repr(data))
    elif case == "int":
        echo(2**100)
        echo(0)
    elif case == "strip":
        echo("\x1b[1;31merror\x1b[0m")
    elif case == "keep":
        echo("\x1b[38:2::1:2:3mcolor\x1b[0m", color=True)
    elif case == "force-strip":
        echo("\x1b[38:2::1:2:3mbold\x1b[0m", color=False)
    elif case == "memory":
        text = io.StringIO()
        echo("first", file=text)
        echo("next", file=text, nl=False)
        print(repr(text.getvalue()), text.closed)
    elif case == "binary-memory":
        raw = io.BytesIO()
        echo(b"\x00data\xff", file=raw)
        print(repr(raw.getvalue()), raw.closed)
    elif case == "file":
        with open("source.py", "w", encoding="utf-8") as output:
            echo("file", file=output, nl=False)
            echo(b" contents", file=output)
            echo("and text", file=output)
    elif case == "wrong-kind":
        try:
            echo("text", file=io.BytesIO())
        except TypeError as error:
            print(str(error))
    elif case == "closed":
        closed = io.StringIO()
        closed.close()
        try:
            echo("text", file=closed)
        except ValueError as error:
            print(str(error))


main(sys.argv[1])
