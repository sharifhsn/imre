"""Compare Click's standard streams, wrapper registry and weak caches."""

import io
import sys
import typing as t

from click._compat import (
    _default_text_stderr,
    _default_text_stdin,
    _default_text_stdout,
    _make_cached_stream_func,
    binary_streams,
    get_text_stdin,
    text_streams,
)


def selected(file: t.IO[t.Any] | None = None, err: bool = False) -> None:
    if file is None:
        if err:
            file = _default_text_stderr()
        else:
            file = _default_text_stdout()
        if file is None:
            return
    file.write("selected\n")
    file.flush()


def exercise(case: str) -> None:
    if case == "selection":
        selected()
        selected(err=True)
        target = io.StringIO()
        selected(target, True)
        print(repr(target.getvalue()))
    elif case == "identity":
        print(_default_text_stdin() is sys.stdin, _default_text_stdout() is sys.stdout)
        print(_default_text_stderr() is sys.stderr)
        first = _default_text_stdin()
        print(first is _default_text_stdin())
    elif case == "stdin":
        stdin = _default_text_stdin()
        if stdin is not None:
            print(stdin.encoding, stdin.errors, stdin.readable(), stdin.isatty())
            print(repr(stdin.read(2)), repr(stdin.read()))
    elif case == "stdout":
        stdout = _default_text_stdout()
        if stdout is not None:
            stdout.write("hello é\n")
            stdout.flush()
    elif case == "stderr":
        stderr = _default_text_stderr()
        if stderr is not None:
            stderr.write("warning ✨\n")
            stderr.flush()
    elif case == "redirect":
        before = _default_text_stdout()
        sink = io.StringIO()
        sys.stdout = sink
        during = _default_text_stdout()
        if during is not None:
            during.write("redirected")
        same = during is _default_text_stdout()
        sys.stdout = sys.__stdout__
        print(during is sink, same, sink.getvalue())
        print(before is _default_text_stdout())
    elif case == "none":
        missing = _make_cached_stream_func(lambda: None, get_text_stdin)
        print(missing() is None, missing() is None)
    elif case == "text":
        reader = text_streams["stdin"]("utf-8", "replace")
        print(reader.encoding, reader.errors, repr(reader.read(1)), repr(reader.read()))
    elif case == "encode":
        writer = text_streams["stdout"]("ascii", "replace")
        writer.write("café\n")
        writer.flush()
    elif case == "binary":
        source = binary_streams["stdin"]()
        print(source.read(1), source.read())
        output = binary_streams["stderr"]()
        output.write(b"raw\xff\n")
        output.flush()
    else:
        raise RuntimeError("unknown standard stream case")


exercise(sys.argv[1])
