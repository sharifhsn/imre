"""Compare sealed UTF-8 files, context cleanup, and process arguments with CPython."""

import argparse
import binascii
import errno
import gzip
import os
import resource
import selectors
import socket
import subprocess
import sys
import tempfile
import time
import zipfile
from contextlib import ExitStack
from pathlib import Path
from textwrap import dedent


ACCEPTED = {
    "argument_aliases": r"""
import sys as process
from bridge import arguments as args
from bridge import opened

print(len(args))
for index in range(1, len(process.argv)):
    print(args[index])
args[0] = "shared program identity"
print(process.argv[0])
process.argv.append("added")
print(args.pop())
args[1] = "replaced empty argument"
print(process.argv[1])
with opened() as stream:
    print(stream.read())
""",
    "typing_member": "from typing import Any\nvalue: Any = 1",
    "parameter_shadow": """
        import sys

        def f(sys: int) -> int:
            return sys

        print(f(42), len(sys.argv) > 0)
    """,
    "whole_regular_file": """
        with open("large.bin", "wb") as output:
            output.write(b"a" * 262144)
        with open("large.bin", "rb") as source:
            with open("large.bin", "ab") as output:
                output.write(b"tail")
            data = source.read()
            print(len(data))
            print(len(source.read()))
        with open("large.bin", "rb") as source:
            print(len(source.read(3)))
            print(len(source.read()))
        with open("large.bin", "r", encoding="utf-8") as text_source:
            with open("large.bin", "wb") as output:
                output.write("é\\r\\nend".encode("utf-8"))
            print(text_source.read())
    """,
    "device_encoding": """
        import locale
        import os
        import sys

        class Descriptor:
            number: int
            calls: int

            def __init__(self, number: int) -> None:
                self.number = number
                self.calls = 0

            def __index__(self) -> int:
                self.calls += 1
                return self.number

        master, slave = os.openpty()
        try:
            fd = Descriptor(slave)
            expected = "utf-8" if sys.flags.utf8_mode else locale.getencoding()
            assert os.device_encoding(fd=fd) == expected
            assert fd.calls == 1
        finally:
            os.close(master)
            os.close(slave)
        assert os.device_encoding(slave) is None
    """,
    "zip_empty_unicode_path": """
        import warnings
        from zipfile import ZipFile
        from zipimport import zipimporter

        warnings.simplefilter("error", UserWarning)
        assert zipimporter("empty-path.zip").get_data("original") == b"payload"
        warnings.simplefilter("ignore", UserWarning)
        warnings.filterwarnings("error", category=UserWarning, module="^zipfile$")
        try:
            ZipFile("empty-path.zip").close()
        except UserWarning as exc:
            print(str(exc))
        else:
            raise AssertionError("missing empty Unicode path warning")
        warnings.simplefilter("ignore", UserWarning)
        with ZipFile("empty-path.zip") as archive:
            print(archive.namelist())
    """,
    "string_io_import": "from io import StringIO\nStringIO()",
    "concat_write_order": r"""
from typing import TextIO

def close_in_argument(stream: TextIO) -> str:
    print("closing argument")
    stream.close()
    return "closed"

def fail() -> str:
    print("failing argument")
    raise ValueError("argument failure")

def remove_owner(streams: list[TextIO]) -> str:
    streams.pop()
    return "only receiver remains"

def write_and_return(stream: TextIO) -> int:
    try:
        stream.write("return" + ":body\n")
        return 7
    finally:
        stream.write("return" + ":finally\n")

with open("output.txt", "w", encoding="utf-8") as stream:
    stream.write("prefix" + "λ\0🙂" + "\n")
    print(stream.write("λ" + "🙂\0"))
    print(stream.write("" + ""))
    print(write_and_return(stream))
    try:
        stream.write("must not write" + close_in_argument(stream) + "tail")
    except ValueError:
        print("closed after arguments")

try:
    with open("late.txt", "w", encoding="utf-8") as stream:
        stream.write("must not write" + fail() + "tail")
except ValueError:
    print("no partial expression write")

reader = open("input.txt", "r", encoding="utf-8")
try:
    reader.write("" + "")
except OSError:
    print("empty concat still checks write mode")
reader.close()
try:
    reader.write("" + "")
except ValueError:
    print("empty concat still checks closed state")
try:
    reader.write(fail() + "must not evaluate the closed file")
except ValueError as error:
    print(str(error))

streams: list[TextIO] = [open("rooted.txt", "w", encoding="utf-8")]
streams[0].write(
    "root:"
    + str(1000000000000000000000000000000000000000000000000000000000009)
    + remove_owner(streams)
    + ":end"
)
print(len(streams))

text = "large write"
for index in range(12):
    text = text + text
with open("large.txt", "w", encoding="utf-8") as stream:
    stream.write(text + "\0λ" + text)
try:
    with open("failing-output", "w", encoding="utf-8") as stream:
        stream.write("prefix" + text + "suffix")
except OSError as error:
    print((error.errno, error.strerror))
""",
    "text_roundtrip": r"""
with open("input.txt", "r", encoding="utf-8") as source:
    print(source.closed)
    text = source.read()
    print(text)
    print(len(text))
    print(source.read())
    source.flush()
print(source.closed)
with open("output.txt", "w", encoding="utf-8") as output:
    print(output.write(text))
    print(output.write("λ🙂\0tail"))
    print(output.write(""))
    output.flush()
    print(output.closed)
print(output.closed)
with open("empty.txt", "r", encoding="utf-8") as empty:
    print(empty.read())
    print(empty.read())
with open("buffered.txt", "w", encoding="utf-8") as writer:
    for size in [122880, 8191, 2]:
        writer.write(bytes(size).decode())
        with open("buffered.txt", "rb") as reader:
            print(len(reader.read()))
    writer.flush()
    with open("buffered.txt", "rb") as reader:
        print(len(reader.read()))
""",
    "splitlines_argument": 'print("a\\nb".splitlines(True))',
    "splitlines_and_formatting": r"""
def nothing() -> None:
    print("None argument evaluated")

texts = ["", "\n", "\r\n", "a\r\nb\rc\nd\ve\ff\x1cg\x1dh\x1ei\x85j\u2028k\u2029", "a\x1fb", "x\n\n", "\0é🙂"]
for text in texts:
    lines = text.splitlines()
    print(len(lines))
    for line in lines:
        print(line)
print(str())
print(str(0))
print(str(-17))
print(str(999999999999999999999999999999999999999999))
print(str(True))
print(str(False))
print(str(None))
print(str("é\0🙂"))
print(str(nothing()))
print(str(ValueError("existing exception")))
""",
    "stored_aliases": r"""
from typing import TextIO

class Holder:
    stream: TextIO

    def __init__(self, stream: TextIO) -> None:
        self.stream = stream

def opened() -> TextIO:
    return open("input.txt", "r", encoding="utf-8")

stream = opened()
holder = Holder(stream)
sequence: list[TextIO] = [stream]
mapping: dict[str, TextIO] = {"source": stream}
optional: TextIO | None = mapping.get("source")
if optional is not None:
    print(optional.read())
holder.stream.close()
print(stream.closed)
print(sequence[0].closed)
print(mapping["source"].closed)
stream.close()
print(stream.closed)
""",
    "target_rebinding": r"""
original = open("input.txt", "r", encoding="utf-8")
with original as target:
    target = open("output.txt", "w", encoding="utf-8")
    target.write("replacement remains open")
print(original.closed)
print(target.closed)
target.close()
print(target.closed)
""",
    "multiple_managers": r"""
first = open("input.txt", "r", encoding="utf-8")
try:
    with first as left, open("missing", "r", encoding="utf-8") as right:
        print("unreachable")
except FileNotFoundError:
    print(first.closed)

first = open("input.txt", "r", encoding="utf-8")
second = open("empty.txt", "r", encoding="utf-8")
second.close()
try:
    with first as left, second as right:
        print("unreachable")
except ValueError:
    print(first.closed)
    print(second.closed)

with open("input.txt", "r", encoding="utf-8") as one, open("output.txt", "w", encoding="utf-8") as two:
    two.write(one.read())
print(one.closed)
print(two.closed)
""",
    "returns_and_loops": r"""
from typing import TextIO

def read_return() -> str:
    with open("input.txt", "r", encoding="utf-8") as stream:
        return stream.read()

def closed_return() -> TextIO:
    with open("input.txt", "r", encoding="utf-8") as stream:
        return stream

print(read_return())
print(closed_return().closed)
streams: list[TextIO] = []
for index in range(4):
    stream = open("input.txt", "r", encoding="utf-8")
    streams.append(stream)
    with stream:
        if index == 0:
            continue
        if index == 2:
            break
        print(stream.read())
for stream in streams:
    print(stream.closed)
stream = open("empty.txt", "r", encoding="utf-8")
stream.close()
index = 0
while index < 3:
    stream = open("empty.txt", "r", encoding="utf-8")
    index += 1
    with stream:
        if index == 1:
            continue
        break
print(stream.closed)
""",
    "body_exception_and_active_error": r"""
def again() -> None:
    raise

stream = open("output.txt", "w", encoding="utf-8")
try:
    with stream:
        stream.write("flushed on exceptional exit")
        raise ValueError("body")
except ValueError as problem:
    print(problem)
    print(stream.closed)
    with open("empty.txt", "r", encoding="utf-8") as inner:
        try:
            again()
        except ValueError as active:
            print(active)
    print(inner.closed)
""",
    "closed_enter_and_binding": r"""
closed = open("empty.txt", "r", encoding="utf-8")
closed.close()
target = open("output.txt", "w", encoding="utf-8")
try:
    with closed as target:
        print("unreachable")
except ValueError:
    print(target.closed)
target.write("unchanged target")
target.close()
with open("empty.txt", "r", encoding="utf-8") as stream:
    stream.close()
    print(stream.closed)
print(stream.closed)
""",
    "mode_and_closed_errors": r"""
from io import UnsupportedOperation as Unsupported

reader = open("input.txt", "r", encoding="utf-8")
writer = open("output.txt", "w", encoding="utf-8")
try:
    reader.write("bad")
except Unsupported:
    print("write unsupported")
try:
    reader.write("bad")
except OSError:
    print("also OSError")
try:
    writer.read()
except ValueError:
    print("also ValueError")
reader.close()
writer.close()
try:
    reader.write("bad")
except Unsupported:
    print("wrong precedence")
except ValueError:
    print("closed write")
try:
    writer.read()
except Unsupported:
    print("wrong precedence")
except ValueError:
    print("closed read")
try:
    reader.flush()
except ValueError:
    print("closed flush")
reader.close()
writer.close()
""",
    "path_errors": r"""
try:
    open("missing", "r", encoding="utf-8")
except FileNotFoundError:
    print("missing")
try:
    open("directory", "r", encoding="utf-8")
except IsADirectoryError:
    print("directory read")
try:
    open("directory", "w", encoding="utf-8")
except OSError:
    print("directory write")
try:
    open("input.txt/child", "r", encoding="utf-8")
except NotADirectoryError:
    print("not directory")
try:
    open("invalid\0path", "r", encoding="utf-8")
except ValueError:
    print("NUL path")
with open("space é🙂.txt", "w", encoding="utf-8") as output:
    output.write("unicode filename")
""",
    "decode_errors": r"""
for path in ["invalid.txt", "truncated.txt"]:
    try:
        with open(path, "r", encoding="utf-8") as stream:
            stream.read()
    except UnicodeDecodeError:
        print("decode")
    try:
        with open(path, "r", encoding="utf-8") as stream:
            stream.read()
    except UnicodeError:
        print("unicode")
    try:
        with open(path, "r", encoding="utf-8") as stream:
            stream.read()
    except ValueError:
        print("value")
""",
    "implicit_close": r"""
def write_file() -> None:
    stream = open("output.txt", "w", encoding="utf-8")
    stream.write("last owner closes and flushes")

write_file()
with open("output.txt", "r", encoding="utf-8") as stream:
    print(stream.read())
""",
    "nested_record_release_order": r"""
from dataclasses import dataclass
from typing import BinaryIO

@dataclass(repr=False, eq=False)
class Leaf:
    stream: BinaryIO

@dataclass(repr=False, eq=False)
class Group:
    first: Leaf
    direct: BinaryIO
    nested: list[Leaf]
    mapped: dict[tuple[int, int], Leaf]
    pair: tuple[Leaf, Leaf]
    last: Leaf

def writer(mark: bytes) -> BinaryIO:
    stream = open("order.bin", "ab")
    stream.write(mark)
    return stream

def group(shared: bool) -> Group:
    first = Leaf(writer(b"A"))
    last = first if shared else Leaf(writer(b"D"))
    nested = [Leaf(writer(b"C")), Leaf(writer(b"E")), Leaf(writer(b"H")), Leaf(writer(b"I"))]
    mapped: dict[tuple[int, int], Leaf] = {}
    for i, mark in enumerate([b"J", b"K", b"L", b"M"]):
        mapped[(i, i + 1)] = Leaf(writer(mark))
    return Group(first, writer(b"B"), nested, mapped,
                 (Leaf(writer(b"F")), Leaf(writer(b"G"))), last)

def discard(shared: bool) -> None:
    owner = group(shared)
    print(owner.first.stream.closed)

with open("order.bin", "wb") as empty:
    pass
discard(False)
discard(True)
with open("order.bin", "rb") as result:
    print(result.read())
""",
    "list_release_order": r"""
from typing import BinaryIO

def writer(mark: bytes) -> BinaryIO:
    stream = open("order.bin", "ab")
    stream.write(mark)
    return stream

def discard(shared: bool) -> None:
    streams: list[BinaryIO] = [writer(b"A"), writer(b"B")]
    if shared:
        streams.append(streams[0])
    else:
        streams.append(writer(b"C"))
    streams.append(writer(b"D"))
    print(len(streams))

with open("order.bin", "wb") as empty:
    pass
discard(False)
discard(True)
with open("order.bin", "rb") as result:
    print(result.read())
""",
    "projected_tuple_release_order": r"""
from dataclasses import dataclass
from typing import BinaryIO

@dataclass(repr=False, eq=False)
class Leaf:
    stream: BinaryIO

def writer(mark: bytes) -> BinaryIO:
    stream = open("order.bin", "ab")
    stream.write(mark)
    return stream

def projected() -> None:
    streams = (writer(b"A"), writer(b"B"), writer(b"C"))
    print(streams[1].closed)

def nested() -> None:
    leaves = (Leaf(writer(b"D")), Leaf(writer(b"E")), Leaf(writer(b"F")))
    print(leaves[1].stream.closed)

def replaced(count: int) -> None:
    streams = (writer(b"G"), writer(b"H"))
    for i in range(count):
        streams = (writer(b"I"), writer(b"J"))
        print(streams[0].closed)

def fail() -> BinaryIO:
    raise ValueError("stop")

def interrupted() -> None:
    streams = (writer(b"K"), writer(b"L"))
    try:
        streams = (writer(b"M"), fail())
    except ValueError:
        print(streams[0].closed)

with open("order.bin", "wb") as empty:
    pass
projected()
nested()
replaced(2)
interrupted()
with open("order.bin", "rb") as result:
    print(result.read())
""",
    "flush_and_close_failure": r"""
from pathlib import Path

stream = open("failing-output", "w", encoding="utf-8")
stream.write("buffered")
try:
    stream.flush()
except OSError as error:
    print((error.errno, error.strerror, repr(error.args)))
print(stream.closed)
try:
    stream.close()
except OSError as error:
    print((error.errno, error.strerror, repr(error.args)))
print(stream.closed)
stream.close()
print(stream.closed)
try:
    Path("failing-output").write_bytes(b"buffered")
except OSError as error:
    print((error.errno, error.strerror, repr(error.args)))
""",
    "close_replaces_completion": r"""
def owned_return() -> list[int]:
    with open("failing-output", "w", encoding="utf-8") as stream:
        stream.write("buffered")
        return [999999999999999999999999999999999999]

outer = open("output.txt", "w", encoding="utf-8")
inner = open("failing-output", "w", encoding="utf-8")
try:
    with outer:
        outer.write("outer still closes")
        with inner:
            inner.write("buffered")
            raise ValueError("body displaced")
except OSError:
    print("close replaces body")
print(outer.closed)
print(inner.closed)
try:
    owned_return()
except OSError:
    print("close replaces return")
""",
    "descriptor_recovery": r"""
for index in range(600):
    try:
        with open("empty.txt", "r", encoding="utf-8") as first, open("missing", "r", encoding="utf-8") as second:
            pass
    except FileNotFoundError:
        pass
with open("output.txt", "w", encoding="utf-8") as output:
    output.write("no descriptor exhaustion")
print("finished")
""",
}

if sys.platform == "linux":
    ACCEPTED["ptsname"] = """
        import errno
        import os

        master, slave = os.openpty()
        try:
            assert os.tcgetpgrp(master) == 0
            reopened = os.open(os.ptsname(master), os.O_RDWR | os.O_NOCTTY)
            try:
                assert os.write(reopened, b'pty') == 3
                assert os.read(master, 3) == b'pty'
            finally:
                os.close(reopened)
            try:
                os.ptsname(slave)
            except OSError as error:
                assert error.errno == errno.ENOTTY
            else:
                raise AssertionError("expected ENOTTY")
        finally:
            os.close(slave)
            os.close(master)
        try:
            os.tcgetpgrp(master)
        except OSError as error:
            assert error.errno == errno.EBADF
        else:
            raise AssertionError("closed tcgetpgrp descriptor")
        try:
            os.tcsetpgrp(master, 0)
        except OSError as error:
            assert error.errno == errno.EBADF
        else:
            raise AssertionError("closed tcsetpgrp descriptor")
    """

ERRORS = {
    "uncaught_missing": ('open("missing", "r", encoding="utf-8")', "FileNotFoundError"),
    "uncaught_decode": (
        'with open("invalid.txt", "r", encoding="utf-8") as stream:\n    stream.read()',
        "UnicodeDecodeError",
    ),
    "uncaught_close": (
        (
            'with open("failing-output", "w", encoding="utf-8") as stream:\n'
            '    stream.write("buffered")\n    raise ValueError("replaced")'
        ),
        "OSError",
    ),
}

REJECTED = {
    "entry_chmod_mode": 'import os\nos.chmod("x", "600")',
    "entry_replace_type": 'import os\nos.replace("x", 0.5)',
    "entry_rename_keyword": 'import os\nos.rename("x", "y", dir_fd=4)',
    "entry_stat_source": 'import os\nos.stat(0.5)',
    "entry_access_flag": 'import os\nos.access("x", "read")',
    "entry_optional_dir": 'import os\nos.rename("x", "y", dst_dir_fd="bad")',
    "entry_forged_stream": """
        import typing as t

        def invalid() -> tuple[t.IO[t.Any], bool]:
            return t.cast(t.IO[t.Any], 37), True

        f, close = invalid()
        f.close()
    """,
    "entry_early_import": """
        import errno

        def invalid() -> int:
            number = errno.EEXIST
            import errno
            return number

        print(invalid())
    """,
    "entry_wrong_method": """
        import typing as t

        class Proxy:
            def __init__(self, f: t.IO[t.Any]) -> None:
                self.f = f

            def __getattr__(self, name: str) -> t.Any:
                return getattr(self.f, name)

            def close(self, arg: int) -> None:
                self.f.close()

        def choose(flag: bool) -> tuple[t.IO[t.Any], bool]:
            f = open("out", "wb")
            if not flag:
                return f, True
            return t.cast(t.IO[t.Any], Proxy(f)), True

        stream, close = choose(True)
        stream.close()
    """,
    "io_any_invalid": "from typing import Any, IO\ndef close(x: IO[Any]) -> None: x.close()\nclose('bad')",
    "io_any_argument": "from typing import Any, IO\ndef close(x: IO[Any]) -> None: x.close(2)",
    "io_any_wrong_owner": "from typing import Any, IO\ndef read(x: IO[Any]) -> str: return x.read()",
    "io_any_invalid_argument": "from typing import IO\ndef read(x: IO[object]) -> None: pass",
    "io_any_unknown": "from typing import Any, IO\ndef bad(x: IO[Any]) -> None: x.unsupported()",
    "io_any_bad_store": """
        import io
        from typing import IO, Any
        class Wrapper:
            def __init__(self, stream: IO[Any]) -> None: self.stream = stream
        wrapper = Wrapper(io.BytesIO())
        wrapper.stream = 1
    """,
    "delegate_factory_args": """
        import io

        class Proxy:
            def make(self, count: int) -> io.BytesIO:
                return io.BytesIO()

            def __getattr__(self, key: str):
                return getattr(self.make(1), key)

        Proxy().read()
    """,
    "delegate_missing_factory": """
        class Proxy:
            def __getattr__(self, key: str):
                return getattr(self.missing(), key)

        Proxy().read()
    """,
    "delegate_property_factory": """
        import io

        class Proxy:
            @property
            def stream(self) -> io.BytesIO:
                return io.BytesIO()

            def __getattr__(self, key: str):
                return getattr(self.stream(), key)

        Proxy().read()
    """,
    "delegate_non_stream": """
        class Proxy:
            def make(self) -> str:
                return "abc"

            def __getattr__(self, key: str):
                return getattr(self.make(), key)

        Proxy().read()
    """,
    "delegate_effectful": """
        import io

        class Proxy:
            def __init__(self, f: io.BytesIO):
                self.stream = f

            def __getattr__(self, key: str):
                print(key)
                return getattr(self.stream, key)

        Proxy(io.BytesIO()).read()
    """,
    "delegate_wrong_key": """
        import io

        class Proxy:
            def __init__(self, f: io.BytesIO):
                self.stream = f

            def __getattr__(self, key: str):
                return getattr(self.stream, "closed")

        Proxy(io.BytesIO()).read()
    """,
    "delegate_absent": """
        class Proxy:
            def __getattr__(self, key: str):
                return getattr(self.stream, key)

        Proxy().read()
    """,
    "delegate_shadowed_getattr": """
        import io

        def getattr(stream: io.BytesIO, name: str) -> int:
            return 4

        class Proxy:
            def __init__(self, f: io.BytesIO):
                self.stream = f

            def __getattr__(self, key: str):
                return getattr(self.stream, key)

        Proxy(io.BytesIO()).read()
    """,
    "text_wrapper_uninitialized": """
        import io

        class Missing(io.TextIOWrapper):
            def __init__(self, f: io.BytesIO):
                self.raw = f

        Missing(io.BytesIO()).read()
    """,
    "text_wrapper_duplicate_initialization": """
        import io

        class Twice(io.TextIOWrapper):
            def __init__(self, f: io.BytesIO):
                super().__init__(f)
                super().__init__(f)

        Twice(io.BytesIO())
    """,
    "text_wrapper_shadowed_super": """
        import io

        class Shadow(io.TextIOWrapper):
            def __init__(self, super: int):
                super().__init__()

        Shadow(2)
    """,
    "text_wrapper_descriptor": """
        import io

        class Shadow(io.TextIOWrapper):
            def __init__(self, f: io.BytesIO):
                super().__init__(f)
                self.encoding = "ascii"

        Shadow(io.BytesIO())
    """,
    "text_wrapper_effectful_destructor": """
        import io

        class SideEffect(io.TextIOWrapper):
            def __init__(self, f: io.BytesIO):
                super().__init__(f)

            def __del__(self):
                print("effect")
                try:
                    self.detach()
                except Exception:
                    pass

        SideEffect(io.BytesIO())
    """,
    "text_wrapper_shadowed_handler": """
        import io
        Exception = KeyError

        class WrongHandler(io.TextIOWrapper):
            def __init__(self, f: io.BytesIO):
                super().__init__(f)

            def __del__(self):
                try:
                    self.detach()
                except Exception:
                    pass

        WrongHandler(io.BytesIO())
    """,
    "text_wrapper_virtual_detach": """
        import io

        class Override(io.TextIOWrapper):
            def __init__(self, f: io.BytesIO):
                super().__init__(f)

            def detach(self):
                print("effect")

            def __del__(self):
                try:
                    self.detach()
                except Exception:
                    pass

        Override(io.BytesIO())
    """,
    "text_wrapper_forwarded_bad_flag": """
        import io
        from typing import Any

        class Forward(io.TextIOWrapper):
            def __init__(self, f: io.BytesIO, **opts: Any):
                super().__init__(f, **opts)

        Forward(io.BytesIO(), line_buffering="yes")
    """,
    "text_wrapper_text_buffer": "import io\nio.TextIOWrapper(io.StringIO()).read()",
    "text_wrapper_duplicated_encoding": (
        "import io\nio.TextIOWrapper(io.BytesIO(), 'utf-8', encoding='ascii')"
    ),
    "text_wrapper_unknown_option": "import io\nio.TextIOWrapper(io.BytesIO(), ignore=True)",
    "text_wrapper_wrong_encoding_type": "import io\nio.TextIOWrapper(io.BytesIO(), 42)",
    "text_wrapper_detach_argument": "import io\nio.TextIOWrapper(io.BytesIO()).detach(42)",
    "csv_explicit_header": "import csv\ncsv.DictReader(['a'], ['name'])",
    "csv_custom_restkey": "import csv\ncsv.DictReader(['a'], restkey='other')",
    "csv_row_mutation": "import csv\nnext(csv.DictReader(['a','b']))['a'] = 'x'",
    "csv_row_key": "import csv\nprint(next(csv.DictReader(['a','b']))[1])",
    "sqlite_unicode_sql": "import sqlite3\ndb = sqlite3.connect(':memory:')\ndb.execute('\\u00a0select 1')",
    "sqlite_returning_batch": "import sqlite3\ndb = sqlite3.connect(':memory:')\ndb.executemany('insert into t values (?) returning n', [(1,), (2,)])",
    "sqlite_multiple_statements": "import sqlite3\ndb = sqlite3.connect(':memory:')\ndb.execute('select 1; select 2')\n",
    "sqlite_dynamic_sql": "import sqlite3\ndef run(sql: str):\n    db = sqlite3.connect(':memory:')\n    db.execute(sql)\nrun('select 1')\n",
    "sqlite_cursor_escapes": "import sqlite3\ndb = sqlite3.connect(':memory:')\ncursor = db.execute('select 1')\n",
    "sqlite_named_parameters": "import sqlite3\ndb = sqlite3.connect(':memory:')\ndb.execute('select :n', {'n': 1})\n",
    "sqlite_nested_parameter": "import sqlite3\ndb = sqlite3.connect(':memory:')\ndb.execute('select ?', ([1],))\n",
    "sqlite_connection_options": "import sqlite3\nsqlite3.connect(':memory:', autocommit=True)\n",
    "csv_writer_binary": "import csv, io\ncsv.writer(io.BytesIO())",
    "csv_writer_numeric": "import csv, io\ncsv.writer(io.StringIO()).writerow([123])",
    "csv_writer_option": "import csv, io\ncsv.writer(io.StringIO(), doublequote=False)",
    "unchecked_memory_stream_cast": """
        from io import BytesIO
        from typing import cast
        def read(objects: dict[str, object]) -> bytes:
            return cast(BytesIO, objects["stream"]).read()
    """,
    "runtime_open_mode_type": 'mode = 1\nopen("input.txt", mode)',
    "runtime_open_file_type": 'mode = "r"\nopen(1.5, mode)',
    "runtime_open_encoding_type": 'mode = "r"\nopen("input.txt", mode, encoding=2)',
    "runtime_open_errors_type": 'mode = "r"\nopen("input.txt", mode, errors=1.5)',
    "runtime_open_duplicate": 'mode = "r"\nopen("input.txt", mode, mode="w")',
    "runtime_open_opener": 'mode = "r"\nopen("input.txt", mode, opener=print)',
    "runtime_open_widen": (
        'from typing import TextIO\ndef read(mode: str) -> TextIO:\n    return open("input.txt", mode)'
    ),
    "escaped_file_target": (
        'with open("input.txt", "rt") as f:\n    print(f.read())\n'
        'with open("input.txt", "rb") as f:\n    print(f.read())\nprint(f.closed)'
    ),
    "read_size_type": 'with open("input.txt", "r") as stream:\n    stream.read("1")',
    "readline_size": 'with open("input.txt", "r", encoding="utf-8") as stream:\n    stream.readline(2)',
    "readlines_keyword": 'open("input.txt").readlines(hint=1)',
    "readlines_float": 'open("input.txt").readlines(1.0)',
    "binary_readlines": 'open("input.txt", "rb").readlines()',
    "binary_writelines": 'open("output.txt", "wb").writelines([b"x"])',
    "private_zip_index": 'from imre._zipimport import open_index\nopen_index("archive.zip")',
    "zipimport_code": 'import zipimport\nzipimport.zipimporter("archive.zip").get_code("module")',
    "gzip_text_codec": 'import gzip\ngzip.open("input.gz", "rt", encoding="latin1")',
    "gzip_binary_encoding": 'import gzip\ngzip.open("input.gz", "rb", encoding="utf-8")',
    "gzip_text_no_encoding": 'import gzip\ngzip.open("input.gz", "rt")',
    "gzip_dynamic_mode": 'import gzip\nmode = "rt"\ngzip.open("input.gz", mode, encoding="utf-8")',
    "seek": 'with open("input.txt", "r", encoding="utf-8") as stream:\n    stream.seek(0)',
    "write_type": 'with open("output.txt", "w", encoding="utf-8") as stream:\n    stream.write(1)',
    "closed_assignment": 'stream = open("input.txt", "r", encoding="utf-8")\nstream.closed = False',
    "text_constructor": "from typing import TextIO\nTextIO()",
    "decode_constructor": 'raise UnicodeDecodeError("not a valid constructor")',
    "generic_context": "with [1] as values:\n    print(values[0])",
    "tuple_target": 'with open("input.txt", "r", encoding="utf-8") as (left, right):\n    pass',
    "attribute_target": 'from typing import TextIO\nclass Box:\n    stream: TextIO\n    def __init__(self, stream: TextIO) -> None:\n        self.stream = stream\nbox = Box(open("input.txt", "r", encoding="utf-8"))\nwith box.stream as box.stream:\n    pass',
    "unknown_sys_member": "import sys\nprint(sys.missing_path_member)",
    "io_unknown_member": "from io import TextCapture\nTextCapture()",
    "string_io_binary_input": "from io import StringIO\nStringIO(b'input')",
    "alias_rebind": 'from sys import argv\nargv = ["replacement"]',
    "shadowed_module_member": "import sys\ndef f(sys: int) -> int:\n    return len(sys.argv)",
    "optional_access": "from typing import TextIO\nstream: TextIO | None = None\nstream.read()",
    "with_uninitialized": 'if False:\n    with open("input.txt", "r", encoding="utf-8") as stream:\n        pass\nprint(stream.closed)',
}

BRIDGE = """from sys import argv as arguments
from typing import TextIO as Stream

def opened() -> Stream:
    return open("input.txt", "r", encoding="utf-8")
"""

INVALID_ARGUMENT = """import sys
for turn in range(2):
    try:
        print(len(sys.argv))
    except UnicodeDecodeError:
        print("invalid UTF-8 argument")
"""


BROKEN_PIPE = """stream = open("fifo", "w", encoding="utf-8")
print("ready")
input()
try:
    stream.write("buffered")
    stream.flush()
except OSError as error:
    print(error.errno)
try:
    stream.close()
except OSError as error:
    print(error.errno)
print(stream.closed)
"""


def write_non_utf8_filename(path: bytes) -> bool:
    try:
        with open(path, "wb") as stream:
            stream.write(b"native filename")
    except OSError as error:
        if error.errno != errno.EILSEQ:
            raise
        return False  # APFS requires UTF-8 filenames.
    return True


def environment() -> dict[str, str]:
    return {**os.environ, "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1"}


def descriptor_limit() -> None:
    """Expose leaked handles without depending on the host's generous default limit."""
    _, hard = resource.getrlimit(resource.RLIMIT_NOFILE)
    soft = 64 if hard == resource.RLIM_INFINITY else min(64, hard)
    resource.setrlimit(resource.RLIMIT_NOFILE, (soft, hard))


def run_with_failing_output(command, *, cwd, **options):
    with ExitStack() as stack:
        target = "/dev/full"
        if sys.platform == "darwin":
            # Reopening the socket succeeds, but writes fail with EDESTADDRREQ.
            sock = stack.enter_context(socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM))
            target = f"/dev/fd/{sock.fileno()}"
            options["pass_fds"] = (sock.fileno(),)
        path = Path(cwd) / "failing-output"
        path.symlink_to(target)
        stack.callback(path.unlink)
        return subprocess.run(command, cwd=cwd, **options)


def run(
    command, cwd: Path, *, limit_descriptors: bool = False, runner=subprocess.run, timeout: int = 60
):
    return runner(
        command,
        cwd=cwd,
        input=b"",
        capture_output=True,
        timeout=timeout,
        check=False,
        env=environment(),
        preexec_fn=descriptor_limit if limit_descriptors else None,
    )


def seed(directory: Path, case: str) -> None:
    directory.mkdir()
    (directory / "input.txt").write_bytes("alpha\r\néλ🙂\rzero\0tail\n".encode())
    (directory / "empty.txt").write_bytes(b"")
    (directory / "invalid.txt").write_bytes(b"valid prefix\xffinvalid")
    (directory / "truncated.txt").write_bytes(b"truncated \xf0\x9f")
    (directory / "output.txt").write_bytes(b"old data that must be truncated")
    (directory / "directory").mkdir()
    if case == "zip_empty_unicode_path":
        member = zipfile.ZipInfo("original")
        # Info-ZIP Unicode Path, version 1, matching CRC and no replacement name.
        member.extra = b"\x75\x70\x05\x00\x01" + binascii.crc32(b"original").to_bytes(4, "little")
        with zipfile.ZipFile(directory / "empty-path.zip", "w") as archive:
            archive.writestr(member, b"payload")
    if case == "zipimport_resources":
        for name, method in [("stored.zip", zipfile.ZIP_STORED), ("deflated.zip", zipfile.ZIP_DEFLATED)]:
            with zipfile.ZipFile(directory / name, "w") as archive:
                archive.writestr(zipfile.ZipInfo("pkg/templates/page.html"), b"hello {{ name }}", compress_type=method)
            with zipfile.ZipFile(directory / (name + ".replacement"), "w") as archive:
                archive.writestr(zipfile.ZipInfo("new/templates/page.html"), b"world {{ name }}", compress_type=method)
            contents = bytearray((directory / name).read_bytes())
            uncompressed_size = contents.index(b"PK\x01\x02") + 24
            contents[uncompressed_size:uncompressed_size + 4] = (1).to_bytes(4, "little")
            (directory / (name + ".short-size")).write_bytes(contents)
    if case == "stream_reads":
        (directory / "truncated-after-open.gz").write_bytes(
            gzip.compress(b"x" * 300_000, compresslevel=0, mtime=0)
        )
        (directory / "long-rows.txt").write_bytes(
            b"a" * 32768 + b"\n" + b"b" * 32769 + b"\r\n" + b"c" * 160000 + b"\rdone"
        )
    if case == "stream_errors":
        first = gzip.compress(b"\n" * 65536, compresslevel=1, mtime=0)
        for name, length in [("partial", 131071), ("bulk", 262144)]:
            second = bytearray(gzip.compress(b"x" * length, compresslevel=6, mtime=0))
            second[10] &= ~1  # Clear BFINAL so the decoder encounters an invalid next block.
            (directory / f"{name}.gz").write_bytes(first + second)
    if case.startswith("stream_"):
        # Split both a CRLF and a four-byte UTF-8 scalar at 8 KiB boundaries.
        contents = b"a" * 8191 + b"\r\n" + b"b" * 8189 + "🙂\rC\n\nD\0".encode()
        (directory / "rows.txt").write_bytes(contents)
        members = gzip.compress(contents[:8192], mtime=0) + gzip.compress(contents[8192:], mtime=0)
        (directory / "rows.gz").write_bytes(members)
        (directory / "empty.gz").write_bytes(gzip.compress(b"", mtime=0))
        (directory / "padded.gz").write_bytes(members + b"\0" * 20)
        (directory / "short.gz").write_bytes(members[:-3])
        (directory / "crc.gz").write_bytes(members[:-8] + bytes([members[-8] ^ 1]) + members[-7:])
        (directory / "invalid-block.gz").write_bytes(bytes.fromhex("1f8b0800000000000003ff") + bytes(16))
        (directory / "invalid-text.gz").write_bytes(gzip.compress(b"bad\xff", mtime=0))
    if case == "stream_errors":
        header = bytes.fromhex("1f8b08040000000000ff") + b"\xff\xff" + bytes(65535)
        # A nonfinal stored block followed by a reserved block type.
        body = bytes.fromhex("00ffff0000") + b"x" * 65535 + b"\x07"
        (directory / "long-header.gz").write_bytes(header + body)


def snapshot(directory: Path) -> dict[str, bytes | None]:
    """Compare all filesystem effects, including untouched inputs and new paths."""
    return {
        str(path.relative_to(directory)): path.read_bytes() if path.is_file() else None
        for path in sorted(directory.rglob("*"))
    }


def check_result(result, category: str | None, label: str) -> None:
    if category:
        assert result.returncode == 1 and category.encode() + b":" in result.stderr, (
            label,
            result.returncode,
            result.stderr[:2000],
        )
    else:
        assert result.returncode == 0 and not result.stderr, (
            label,
            result.returncode,
            result.stderr[:2000],
        )
    assert b"Sanitizer" not in result.stderr, (label, result.stderr)


def broken_pipe(command: list[str], directory: Path) -> bytes:
    """Close the FIFO reader only after the child has opened its writer."""
    directory.mkdir()
    fifo = directory / "fifo"
    os.mkfifo(fifo)
    reader = os.open(fifo, os.O_RDONLY | os.O_NONBLOCK)
    process = None
    try:
        process = subprocess.Popen(
            command,
            cwd=directory,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
            env=environment(),
        )
        assert process.stdout is not None
        prefix = bytearray()
        deadline = time.monotonic() + 10
        with selectors.DefaultSelector() as selector:
            selector.register(process.stdout, selectors.EVENT_READ)
            while len(prefix) < len(b"ready\n"):
                remaining = deadline - time.monotonic()
                assert remaining > 0 and selector.select(remaining), (
                    "FIFO open handshake timed out"
                )
                part = os.read(process.stdout.fileno(), len(b"ready\n") - len(prefix))
                assert part, "child exited before FIFO open handshake"
                prefix.extend(part)
        assert prefix == b"ready\n", prefix
        os.close(reader)
        reader = -1
        output, error = process.communicate(input=b"continue\n", timeout=10)
        assert process.returncode == 0 and not error, (
            "broken FIFO must be a catchable error",
            process.returncode,
            error,
        )
        return bytes(prefix) + output
    finally:
        if reader >= 0:
            os.close(reader)
        if process is not None:
            if process.poll() is None:
                process.kill()
            process.communicate(timeout=10)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument("--target")
    parser.add_argument("--opt-levels", nargs="+", default=["0", "3"])
    parser.add_argument("--sanitize", action="store_true")
    args = parser.parse_args()
    compiler = str(args.compiler.resolve())
    flags = ["--runtime", str(args.runtime.resolve()), "--clang", args.clang]
    if args.target:
        flags += ["--target", args.target]
    if args.lto_linker:
        flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.sanitize:
        flags += ["--sanitize"]
    passed = 0
    with tempfile.TemporaryDirectory(prefix="imre-files-") as directory:
        temporary = Path(directory)
        for call in (
            'gzip.open("out.gz", "wb")',
            'gzip.open("out.gz", mode="ab")',
            'gzip.GzipFile("out.gz", "xb")',
        ):
            path = temporary / "gzip_writer.py"
            path.write_text(f"import gzip\nwith {call} as f:\n    f.write(b'x')\n")
            result = run([compiler, "check", str(path)], temporary)
            assert result.returncode == 1 and result.stderr, (call, result.stderr)
            passed += 1
        for name, source in REJECTED.items():
            path = temporary / f"{name}.py"
            path.write_text(dedent(source), encoding="utf-8")
            result = run([compiler, "check", str(path)], temporary)
            assert result.returncode == 1 and result.stderr, (name, result)
            passed += 1
        for module in ["sys", "io", "gzip", "zlib"]:
            project = temporary / f"shadow-{module}"
            project.mkdir()
            (project / "main.py").write_text(f"import {module}\n")
            (project / f"{module}.py").write_text("def value() -> int:\n    return 1\n")
            result = run([compiler, "check", str(project / "main.py")], temporary)
            assert result.returncode == 1 and b"standard-library" in result.stderr, (
                module,
                result.stderr,
            )
            passed += 1
        cases = [(name, source, None) for name, source in ACCEPTED.items()]
        for fixture in sorted((Path(__file__).parent / "fixtures/files").glob("*.py")):
            if fixture.stem == "copy_file_range" and (
                sys.platform != "linux"
                or run([args.python, "-c", "import os, sys; sys.exit(not hasattr(os, 'copy_file_range'))"], temporary).returncode
            ):
                continue
            source = fixture.read_text(encoding="utf-8")
            cases.append((fixture.stem, source, None))
        cases += [
            (name, source, category) for name, (source, category) in ERRORS.items()
        ]
        for name, source, category in cases:
            project = temporary / name
            project.mkdir()
            path = project / "main.py"
            path.write_text(dedent(source), encoding="utf-8")
            (project / "bridge.py").write_text(BRIDGE, encoding="utf-8")
            runner = run_with_failing_output if '"failing-output"' in source else subprocess.run
            argv = (
                ["", "é λ🙂", "space separated"] if name == "argument_aliases" else []
            )
            reference_dir = project / "cpython"
            seed(reference_dir, name)
            reference = run(
                [args.python, "-E", "-B", str(path), *argv],
                reference_dir,
                limit_descriptors=name == "descriptor_recovery",
                runner=runner,
            )
            check_result(reference, category, f"CPython {name}")
            expected_files = snapshot(reference_dir)
            for level in args.opt_levels:
                binary = project / f"native-O{level}"
                llvm = project / f"native-O{level}.ll"
                built = run(
                    [
                        compiler,
                        "build",
                        str(path),
                        "--module-root",
                        str(project),
                        "-o",
                        str(binary),
                        *(["--emit-llvm", str(llvm)] if name == "text_roundtrip" else []),
                        "--opt-level",
                        level,
                        *flags,
                    ],
                    temporary,
                )
                assert built.returncode == 0, (name, level, built.stderr.decode())
                if name == "text_roundtrip":
                    assert "call void @imre_args_init" not in llvm.read_text()
                    assert "call void @imre_args_clear" not in llvm.read_text()
                native_dir = project / f"imre-O{level}"
                seed(native_dir, name)
                actual = run(
                    [str(binary), *argv],
                    native_dir,
                    limit_descriptors=name == "descriptor_recovery",
                    runner=runner,
                )
                check_result(actual, category, f"Imre {name} O{level}")
                assert actual.stdout == reference.stdout, (
                    name,
                    level,
                    actual.stdout,
                    reference.stdout,
                )
                assert snapshot(native_dir) == expected_files, (
                    name,
                    level,
                    "file bytes differ",
                )
                binary.unlink()
                passed += 1

        # CPython surrogateescapes invalid Unix argv bytes; the native string domain
        # deliberately rejects them. Check retry and cleanup at that explicit boundary.
        path = temporary / "invalid_argument.py"
        path.write_text(INVALID_ARGUMENT)
        for level in args.opt_levels:
            binary = temporary / f"invalid-argument-O{level}"
            built = run(
                [
                    compiler,
                    "build",
                    str(path),
                    "-o",
                    str(binary),
                    "--opt-level",
                    level,
                    *flags,
                ],
                temporary,
            )
            assert built.returncode == 0, built.stderr.decode()
            actual = run([os.fsencode(binary), b"\xff"], temporary)
            check_result(actual, None, "invalid argument")
            assert actual.stdout == b"invalid UTF-8 argument\n" * 2, actual.stdout
            passed += 1
        path = temporary / "broken_pipe.py"
        path.write_text(BROKEN_PIPE)
        reference = broken_pipe(
            [args.python, "-I", str(path)], temporary / "pipe-cpython"
        )
        assert reference == f"ready\n{errno.EPIPE}\n{errno.EPIPE}\nTrue\n".encode(), reference
        for level in args.opt_levels:
            binary = temporary / f"broken-pipe-O{level}"
            built = run(
                [
                    compiler,
                    "build",
                    str(path),
                    "-o",
                    str(binary),
                    "--opt-level",
                    level,
                    *flags,
                ],
                temporary,
            )
            assert built.returncode == 0, built.stderr.decode()
            actual = broken_pipe([str(binary)], temporary / f"pipe-imre-O{level}")
            assert actual == reference, (level, actual, reference)
            passed += 1
    print(
        f"Passed {passed} file/argument checks (optimization levels {args.opt_levels}; ASan={args.sanitize})"
    )


if __name__ == "__main__":
    main()
