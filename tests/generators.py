"""Compare first-class generators and generator context managers with CPython."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from assignments import main

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "generators"

ITERATOR = "from collections.abc import Iterator\n"
CONTEXT = "from contextlib import contextmanager\n" + ITERATOR

REJECTED = {
    "sent_value": ITERATOR
    + "def values() -> Iterator[int]:\n    received = yield 1\n    yield 2\nfor value in values():\n    print(value)\n",
    "yield_operand": ITERATOR
    + "def values() -> Iterator[int]:\n    print((yield 1))\nfor value in values():\n    print(value)\n",
    "delegated_result": ITERATOR
    + "def inner() -> Iterator[int]:\n    yield 1\ndef outer() -> Iterator[int]:\n    result = yield from inner()\n    yield 2\nprint(list(outer()))\n",
    "close_observed_bare": ITERATOR
    + "def values() -> Iterator[int]:\n    try:\n        yield 1\n    except:\n        print('closing')\n        raise\nfor value in values():\n    break\n",
    "close_observed_base": ITERATOR
    + "def values() -> Iterator[int]:\n    try:\n        yield 1\n    except BaseException:\n        print('closing')\n        raise\nfor value in values():\n    break\n",
    "close_observed_exit": ITERATOR
    + "def values() -> Iterator[int]:\n    try:\n        yield 1\n    except (ValueError, GeneratorExit):\n        print('closing')\nfor value in values():\n    break\n",
    "generator_function_value": ITERATOR
    + "def values() -> Iterator[int]:\n    yield 1\nsaved = values\nprint(list(saved()))\n",
    "close_argument": ITERATOR
    + "def values() -> Iterator[int]:\n    yield 1\nsaved = values()\nsaved.close(1)\n",
    "generator_throw": ITERATOR
    + "def values() -> Iterator[int]:\n    yield 1\nsaved = values()\nsaved.throw(ValueError('x'))\n",
    "local_generator_value": ITERATOR
    + "def outer() -> list[int]:\n    def values() -> Iterator[int]:\n        yield 1\n    saved = values\n    return list(saved())\nprint(outer())\n",
    "local_generator_rebound_capture": ITERATOR
    + "def outer() -> list[int]:\n    limit = 1\n    def values() -> Iterator[int]:\n        yield limit\n    saved = values()\n    limit = 2\n    return list(saved)\nprint(outer())\n",
    "iterable_parameter": "from collections.abc import Iterable, Iterator\ndef values() -> Iterator[int]:\n    yield 1\ndef total(items: Iterable[int]) -> int:\n    return sum(items)\nprint(total(values()))\n",
    "wrong_item": ITERATOR
    + "def values() -> Iterator[int]:\n    yield 'text'\nprint(list(values()))\n",
    "returned_value": ITERATOR
    + "def values() -> Iterator[int]:\n    yield 1\n    return 2\nprint(list(values()))\n",
    "wrong_consumer": ITERATOR
    + "def values() -> Iterator[int]:\n    yield 1\ndef take(items: Iterator[str]) -> str:\n    return next(items)\nprint(take(values()))\n",
    "reversed_generator": ITERATOR
    + "def values() -> Iterator[int]:\n    yield 1\nprint(list(reversed(values())))\n",
    "generator_length": ITERATOR
    + "def values() -> Iterator[int]:\n    yield 1\nprint(len(values()))\n",
    "context_sent_value": CONTEXT
    + "@contextmanager\ndef manager() -> Iterator[int]:\n    received = yield 1\nwith manager() as value:\n    print(value)\n",
    "context_missing_return": CONTEXT
    + "@contextmanager\ndef quiet() -> Iterator[None]:\n    try:\n        yield\n    except ValueError:\n        pass\ndef read() -> int:\n    with quiet():\n        return 1\nprint(read())\n",
}

ERRORS = {
    "generator_raises": (
        ITERATOR
        + "def values(limit: int) -> Iterator[int]:\n    try:\n        for index in range(limit):\n            if index == 2:\n                raise ValueError('bad item')\n            yield index\n    finally:\n        print('cleanup')\nfor value in values(5):\n    print(value)\n",
        "ValueError: bad item",
    ),
    "next_exhausted": (
        ITERATOR
        + "def values() -> Iterator[int]:\n    yield 1\nsaved = values()\nprint(next(saved))\nprint(next(saved))\n",
        "StopIteration",
    ),
    "stop_iteration_inside": (
        ITERATOR
        + "def values() -> Iterator[int]:\n    yield 1\n    raise StopIteration('inside')\nprint(list(values()))\n",
        "RuntimeError: generator raised StopIteration",
    ),
    "finished_after_error": (
        ITERATOR
        + "def values() -> Iterator[int]:\n    yield 1\n    raise KeyError('once')\nsaved = values()\nprint(next(saved))\ntry:\n    next(saved)\nexcept KeyError as error:\n    print('caught', error)\nprint(next(saved, -1))\nnext(saved)\n",
        "StopIteration",
    ),
    "close_cleanup_fails": (
        ITERATOR
        + "def values() -> Iterator[int]:\n    try:\n        yield 1\n    finally:\n        raise KeyError('cleanup')\nsaved = values()\nprint(next(saved))\nsaved.close()\n",
        "KeyError",
    ),
    "consumer_raises": (
        ITERATOR
        + "def values() -> Iterator[int]:\n    try:\n        yield 1\n        yield 2\n    finally:\n        print('cleanup')\nfor value in values():\n    print(value)\n    raise OSError('consumer')\n",
        "OSError: consumer",
    ),
    "context_translates": (
        CONTEXT
        + "@contextmanager\ndef translate() -> Iterator[None]:\n    try:\n        yield\n    except KeyError as error:\n        raise LookupError('translated') from error\n    finally:\n        print('cleanup')\nwith translate():\n    raise KeyError('missing')\n",
        "LookupError: translated",
    ),
    "context_propagates": (
        CONTEXT
        + "@contextmanager\ndef watch() -> Iterator[str]:\n    try:\n        yield 'value'\n    except KeyError:\n        print('not this one')\n    finally:\n        print('cleanup')\nwith watch() as value:\n    raise ValueError(value)\n",
        "ValueError: value",
    ),
    "context_setup_fails": (
        CONTEXT
        + "@contextmanager\ndef broken(flag: bool) -> Iterator[None]:\n    if flag:\n        raise OSError('setup')\n    yield\nwith broken(True):\n    print('unreachable')\n",
        "OSError: setup",
    ),
    "context_exit_fails": (
        CONTEXT
        + "@contextmanager\ndef broken() -> Iterator[None]:\n    yield\n    raise OSError('teardown')\nwith broken():\n    print('body')\n",
        "OSError: teardown",
    ),
}


if __name__ == "__main__":
    main(
        fixtures=FIXTURES,
        rejections=REJECTED,
        imported_rejections={},
        errors=ERRORS,
        label="generator",
        description=__doc__,
        # Every producer adds a frame thunk; allow a debug compiler on a busy host.
        build_timeouts={path.stem: 240 for path in FIXTURES.glob("*.py")},
    )
