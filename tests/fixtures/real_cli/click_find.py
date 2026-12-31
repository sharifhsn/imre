"""Run Click's binary stream lookup and metadata compatibility helpers."""

import io
import sys
from typing import TextIO

from click._compat import (
    _find_binary_reader,
    _find_binary_writer,
    _is_compatible_text_stream,
    _stream_is_misconfigured,
    get_best_encoding,
)


def attributes(stream: TextIO) -> None:
    print(get_best_encoding(stream), _stream_is_misconfigured(stream))
    print(_is_compatible_text_stream(stream, None, None))
    print(_is_compatible_text_stream(stream, "utf-8", "strict"))
    print(_is_compatible_text_stream(stream, "utf-8", "replace"))


def exercise(case: str) -> None:
    if case == "memory":
        stream = io.StringIO("abc")
        print(_find_binary_reader(stream) is None, _find_binary_writer(stream) is None)
        attributes(stream)
    elif case == "binary":
        data = io.BytesIO(b"hello")
        reader = _find_binary_reader(data)
        writer = _find_binary_writer(data)
        if reader is not None and writer is not None:
            print(reader is writer, reader.read(2), writer.write(b"!"), data.getvalue())
        data.close()
        print(_find_binary_reader(data) is None, _find_binary_writer(data) is None)
    elif case == "wrapper":
        raw = io.BytesIO("é猫".encode())
        text = io.TextIOWrapper(raw, encoding="utf-8", errors="replace")
        attributes(text)
        found = _find_binary_reader(text)
        if found is not None:
            print(found is _find_binary_writer(text), found.read(2), text.read())
            text.close()
            print(found.closed, found is _find_binary_reader(text))
    elif case == "ascii":
        ascii_stream = io.TextIOWrapper(io.BytesIO(), encoding="ascii")
        attributes(ascii_stream)
    elif case == "read":
        with open("source.py", "r", encoding="utf-8") as source:
            attributes(source)
            file = _find_binary_reader(source)
            if file is not None:
                print(file is _find_binary_reader(source), file.read(2), source.read())
                print(_find_binary_writer(source) is file)
    elif case == "write":
        with open("source.py", "w", encoding="utf-8") as target:
            target.write("first")
            binary = _find_binary_writer(target)
            if binary is not None:
                print(binary.write(b"second"), binary is _find_binary_writer(target))
                target.flush()
                target.write("third")
    elif case == "stdin":
        stdin = _find_binary_reader(sys.stdin)
        if stdin is not None:
            print(stdin.read(1), repr(sys.stdin.read(2)), repr(sys.stdin.readline()))
    elif case == "stdout":
        output = sys.stdout
        if output is not None:
            stdout = _find_binary_writer(output)
            if stdout is not None:
                print("text")
                stdout.write(b"binary\n")
                stdout.flush()
                output.flush()
    elif case == "stderr":
        stderr = _find_binary_writer(sys.stderr)
        if stderr is not None:
            stderr.write(b"error\n")
            stderr.flush()
    else:
        raise RuntimeError("unknown stream lookup case")


exercise(sys.argv[1])
