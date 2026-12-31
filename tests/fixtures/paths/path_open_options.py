"""Compare scalar reads and runtime argument errors to CPython."""

import os

with open("example.txt", "w") as f:
    f.write("hello, 猫")

with open("example.txt", errors="surrogateescape") as f:
    print(f.read())

try:
    open("a", "rb", errors="backslashreplace")
except ValueError as exc:
    print(type(exc).__name__, str(exc))

try:
    os.path.expanduser(42)
except TypeError as exc:
    print(type(exc).__name__, str(exc))
