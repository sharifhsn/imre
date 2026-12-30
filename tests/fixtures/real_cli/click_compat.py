"""Run Click's real stream selection, correction and wrapping paths."""

import io
import sys
from typing import BinaryIO

from click._compat import (
    _find_binary_reader,
    _find_binary_writer,
    _force_correct_text_reader,
    _force_correct_text_writer,
    _make_text_stream,
    _NonClosingTextIOWrapper,
)


def send(raw: BinaryIO) -> None:
    stream = _force_correct_text_writer(raw, "utf-8", None)
    print(stream.writable(), stream.isatty(), stream.write("café"))
    print(stream.write("\n"), stream.write("tail"))


def exercise(case: str) -> None:
    if case == "reader":
        raw = io.BytesIO(b"\xc3\xa9\r\nbad\xff")
        reader = _force_correct_text_reader(raw, "utf-8", None)
        print(reader.encoding, reader.errors, reader.readable(), reader.isatty())
        print(repr(reader.read(1)), repr(reader.read()))
    elif case == "automatic":
        stream = _make_text_stream(io.BytesIO(b"ab\xfc"), None, None)
        print(stream.encoding, stream.errors, stream.read())
    elif case == "writer":
        target = io.BytesIO()
        send(target)
        print(target.closed, target.getvalue())
    elif case == "encode":
        binary = io.BytesIO()
        out = _force_correct_text_writer(binary, "ascii", "replace")
        print(out.encoding, out.errors, out.write("猫é\n"))
        print(binary.getvalue())
    elif case == "proxy-write":
        result = io.BytesIO()
        wrapped_output = _make_text_stream(result, "utf-8", "strict")
        wrapped_output.write("before")
        write_buffer = _find_binary_writer(wrapped_output)
        if write_buffer is not None:
            print(write_buffer is wrapped_output.buffer, write_buffer is result)
            wrapped_output.flush()
            mutable = bytearray(b"\x00raw")
            mutable += b"\xff"
            print(write_buffer.write(mutable), repr(mutable))
            write_buffer.flush()
            wrapped_output.write("after")
            wrapped_output.flush()
            print(result.getvalue())
    elif case == "proxy-read":
        raw_input = io.BytesIO(b"abc\xe2\x82\xac")
        wrapped_input = _make_text_stream(raw_input, "utf-8", "strict")
        read_buffer = _find_binary_reader(wrapped_input)
        if read_buffer is not None:
            print(read_buffer is wrapped_input.buffer, read_buffer is raw_input)
            print(read_buffer.read(3), wrapped_input.read())
    elif case == "proxy-detach":
        retained = io.BytesIO()
        live = _make_text_stream(retained, "utf-8", "strict")
        prior = _find_binary_writer(live)
        detached = live.detach()
        print(prior is detached, _find_binary_writer(live) is None)
        if prior is not None:
            print(prior.write(b"after"), retained.getvalue(), retained.closed)
    elif case == "proxy-closed":
        underlying = io.BytesIO()
        overlay = _make_text_stream(underlying, "utf-8", "strict")
        overlay.close()
        closed_buffer = _find_binary_writer(overlay)
        if closed_buffer is not None:
            print(closed_buffer is overlay.buffer, closed_buffer.closed)
            try:
                closed_buffer.write(b"x")
            except ValueError as exc:
                print(str(exc))
    elif case == "memory":
        text = io.StringIO("ready")
        kept = _force_correct_text_reader(text, None, None)
        print(kept is text, kept.read())
        print(_force_correct_text_writer(text, "ascii", "replace") is text)
    elif case == "compatible":
        wrapped = io.TextIOWrapper(io.BytesIO(b"data"), encoding="utf-8")
        same = _force_correct_text_reader(wrapped, "utf-8", "strict")
        print(same is wrapped, same.read())
    elif case == "recode":
        original = io.TextIOWrapper(io.BytesIO(b"\xc3\xa9"), encoding="ascii")
        correct = _force_correct_text_reader(original, None, None)
        print(correct is original, correct.encoding, correct.errors, correct.read())
    elif case == "closed":
        closed = io.BytesIO()
        closed.close()
        print(_force_correct_text_reader(closed, "utf-8", None) is closed)
        print(_force_correct_text_writer(closed, None, None) is closed)
    elif case == "unknown":
        try:
            _force_correct_text_reader(io.BytesIO(), "unknown-codec", None)
        except LookupError as exc:
            print(str(exc))
    elif case == "detach":
        inner = io.BytesIO(b"a\nb")
        view = _NonClosingTextIOWrapper(inner, "utf-8", "strict")
        print(repr(view.readline()), view.isatty(), view.seekable())
        saved = view.buffer
        print(view.detach() is saved, view.buffer is None, inner.closed)
        print(view.isatty())
    elif case == "file":
        with open("source.py", "rb") as source:
            file = _force_correct_text_reader(source, "utf-8", None, force_readable=True)
            print(file.readable(), file.writable(), file.seekable())
            print(repr(file.read(2)), repr(file.read()))
    elif case == "raw":
        with open("source.py", "rb", buffering=0) as source:
            disk = _force_correct_text_reader(source, "utf-8", None)
            print(disk.read(1), disk.read(2), repr(disk.read()))
    elif case == "output":
        with open("source.py", "wb") as dest:
            send(dest)
            print(dest.closed, dest.write(b"!"))
    elif case == "stdin":
        stdin = _force_correct_text_reader(sys.stdin, "utf-8", "replace")
        print(stdin.encoding, stdin.errors, stdin.read(2), repr(stdin.read()))
    elif case == "stdout":
        stream_out = sys.stdout
        if stream_out is not None:
            stdout = _force_correct_text_writer(stream_out, "ascii", "replace")
            stdout.write("output é\n")
            stdout.flush()
    else:
        raise RuntimeError("unknown stream correction case")


exercise(sys.argv[1])
