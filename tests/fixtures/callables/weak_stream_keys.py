import io
from typing import TextIO, BinaryIO
from collections.abc import MutableMapping
from weakref import WeakKeyDictionary


def lifetime() -> None:
    cache: MutableMapping[TextIO, TextIO] = WeakKeyDictionary()
    data = io.StringIO("data")
    key = io.StringIO("key")
    cache[key] = data
    print(len(cache), key in cache)
    key.close()
    print(key in cache, cache.get(key) is data)
    other = io.StringIO("other")
    cache[key] = other
    print(cache.get(key) is other, len(cache))
    alias = key
    del key
    print(len(cache), cache.get(alias) is other)
    del alias
    print(len(cache))


def binary() -> None:
    cache: MutableMapping[BinaryIO, int] = WeakKeyDictionary()
    one = io.BytesIO()
    two = io.BytesIO()
    print(cache.get(one) is None)
    cache[one] = 0
    cache[two] = 42
    print(len(cache), cache.get(one), cache.get(two))
    del one
    print(len(cache), two in cache)
    del two
    print(len(cache))


def cascade() -> None:
    cache: MutableMapping[TextIO, TextIO] = WeakKeyDictionary()
    key = io.StringIO("1")
    second = io.StringIO("2")
    last = io.StringIO("3")
    cache[key] = second
    cache[second] = last
    print(len(cache))
    del second
    print(len(cache))
    del key
    print(len(cache), last.closed)


lifetime()
binary()
cascade()
