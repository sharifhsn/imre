"""A frozen set used where another type is required is named `frozenset` in the TypeError."""
import functools
import io
import os
import shlex
import sys
import textwrap


def main() -> None:
    numbers: frozenset[int] = frozenset({1, 2})
    words: frozenset[str] = frozenset({"a"})
    plain: set[int] = {1}
    try:
        print(shlex.quote(numbers))
    except TypeError as error:
        print("quote:", error)
    try:
        print(shlex.quote(words))
    except TypeError as error:
        print("quote:", error)
    try:
        print(shlex.quote(plain))
    except TypeError as error:
        print("quote:", error)
    try:
        print(textwrap.dedent(numbers))
    except TypeError as error:
        print("dedent:", error)
    try:
        list.reverse(numbers)
    except TypeError as error:
        print("reverse:", error)
    try:
        list.reverse(words)
    except TypeError as error:
        print("reverse:", error)
    try:
        print(sys.intern(numbers))
    except TypeError as error:
        print("intern:", error)
    try:
        print(sys.intern(plain))
    except TypeError as error:
        print("intern:", error)
    try:
        print(functools.reduce(numbers, [1, 2, 3]))
    except TypeError as error:
        print("reduce:", error)
    try:
        io.StringIO().write(words)
    except TypeError as error:
        print("write:", error)
    try:
        print("text".encode(numbers))
    except TypeError as error:
        print("encode:", error)
    try:
        print(b"data".decode("utf-8", words))
    except TypeError as error:
        print("decode:", error)
    try:
        print(numbers in b"data")
    except TypeError as error:
        print("in bytes:", error)
    try:
        print("a\tb".expandtabs(numbers))
    except TypeError as error:
        print("expandtabs:", error)
    try:
        print(os.fspath(words))
    except TypeError as error:
        print("fspath:", error)


main()
