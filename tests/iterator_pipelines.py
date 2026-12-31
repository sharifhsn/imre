"""Compare immediate lazy iterator pipelines and their observable effects."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from assignments import main

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "iterator_pipelines"

REQUIRE_INT = "def require_int(value: int) -> int:\n    return value\n"

COUNTER = (FIXTURES / "record_next.py").read_text().split("source = Counter(2)")[0]
PULL = COUNTER + "print(next(Counter(2)))\n"

REJECTED = {
    "armedgen_twice": '''def scan(flag: bool, data: list[int]) -> None:
    if flag:
        values = (k * 3 for k in data if k > 1)
        for n in values:
            print(n)
        print(sum(values))
    print("end")


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
''',
    "armedgen_outside": '''def scan(flag: bool, data: list[int]) -> None:
    if flag:
        values = (k for k in data)
    if flag:
        print(sum(values))


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
''',
    "armedgen_source_alias": '''def scan(flag: bool, data: list[int]) -> None:
    if flag:
        from warnings import simplefilter as values
        values = (k * 3 for k in data if k > 1)
        for n in values:
            print(n)
    print("end")


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
''',
    "armedgen_frame": '''def scan(flag: bool, data: list[int]) -> None:
    if flag:
        values = (k for k in data)
        print(sum(values))
        print('values' in locals())
    print("end")


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
''',
    "armedgen_repeat": '''def scan(flag: bool, data: list[int]) -> None:
    if flag:
        for j in data:
            values = (k * 3 for k in data if k > 1)
            for n in values:
                print(n)
    print("end")


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
''',
    "armedgen_duplicate": '''def scan(flag: bool, data: list[int]) -> None:
    if flag:
        values = (k * 3 for k in data if k > 1)
        for n in values:
            print(n)
    else:
        values = (k * 5 for k in data if k > 1)
        for n in values:
            print(n)


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
''',
    "nx_type_error": PULL.replace("return self.at", "return 'wrong'"),
    "nx_optionalarg": PULL.replace("__next__(self)", "__next__(self, delta: int = 1)").replace(
        "self.at += 1", "self.at += delta"
    ),
    "nx_extra": COUNTER.replace("__next__(self)", "__next__(self, count: int)") + """try:
    print(next(Counter(1)))
except TypeError as exc:
    print(exc)
""",
    "nx_wrong_iterator": COUNTER.replace('-> "Counter"', '-> int').replace(
        "return self\n", "return 7\n"
    ) + """try:
    print(iter(Counter(2)))
except TypeError as exc:
    print(exc)
""",
    "private_target_alias": "from gettext import gettext as _\nprint([_(\"x\") for _ in [1, 2]])\n",
    "private_target_function": "def read(x: int) -> int:\n    return x\nprint([read(i) for read in [1] for i in range(2)])\n",
    "private_target_module": "import math\nprint([math.sqrt(3.0) for math in [2]])\n",
    "map_type_incompatible_selector": """from typing import Any


class Parent:
    def __init__(self, value: int) -> None:
        self.value = value


class Other:
    def __init__(self, value: int) -> None:
        self.value = value


def receive(item: type[Any] | Parent | None) -> None:
    print(item is int)


receive(Other(1))
""",
    "map_type_null_selector": """from typing import Any


class Marker:
    def __init__(self, value: int) -> None:
        self.value = value


def required(item: type[Any] | tuple[type[Any], ...] | Marker) -> None:
    print(item is int)


def caller(item: type[Any] | Marker | None) -> None:
    required(item)


caller(None)
""",
    "map_type_narrow_selector": """from typing import Any


class Marker:
    def __init__(self, value: int) -> None:
        self.value = value


def only_one(value: type[Any] | tuple[type[Any], ...] | Marker | None) -> type[Any] | Marker | None:
    return value


print(only_one(tuple(map(type, [1, 2]))) is int)
""",
    "map_type_wrong_target": """def collect(items: list[int]) -> tuple[str, ...]:
    return tuple(map(type, items))


print(collect([1]))
""",
    "map_type_bad_item": """def square(n: int) -> int:
    return n * n


print(tuple(map(square, ["cat", "dog"])))
""",
    "map_type_bad_arity": """def plus(a: int, b: int) -> int:
    return a + b


print(tuple(map(plus, [1, 2])))
""",
    "map_type_extra_source": """print(tuple(map(type, [1], ["x"])))
""",
    "map_type_not_iterable": """print(tuple(map(type, 12)))
""",
    "map_type_int_promise": """from typing import Any


def promise(x: Any) -> tuple[int, ...]:
    return tuple(map(type, x))


print(promise((1, 2)))
""",
    "map_type_wrong_class": """from typing import Any


def choose(value: Any) -> type[Any]:
    return tuple(map(type, value))


print(choose([1]))
""",
    "map_type_arguments": """print(tuple(map(type, ["a"]), 1))
""",
    "boxed_iterator_return_list": """from typing import Iterator


def read(items: list[int]) -> Iterator[int]:
    return items


print(next(read([1])))
""",
    "boxed_iterator_wrong_result": """from typing import Iterator


def read(items: list[str]) -> Iterator[int]:
    return iter(items)


print(next(read(["one"])))
""",
    "boxed_iterator_erased_to_int": """from typing import Iterator, Any


def read(value: Any) -> Iterator[int]:
    return iter(value)


print(next(read(["one"])))
""",
    "boxed_iterator_type_var": """from typing import Any, Iterable, Iterator, TypeVar

T = TypeVar("T")


def read(items: Iterable[T]) -> Iterator[T]:
    return iter(["wrong"])


def run(items: Any) -> None:
    print(next(read(items)))


run([1, 2, 3])
""",
    "boxed_iterator_custom": """from typing import Any, Iterator


class Reader:
    def __iter__(self) -> Iterator[int]:
        print("called")
        return iter([1])


def read(value: Any) -> None:
    print(next(iter(value)))


read(Reader())
""",
    "boxed_iterator_wrong_default": """from typing import Any


def read(value: Any) -> int:
    return next(iter(value))


print(read(["word"]))
""",
    "boxed_iterator_lazy_alias": """from typing import Iterator


def make(items: list[int]) -> Iterator[int]:
    def iter(seq: list[int]) -> list[int]:
        return seq

    return iter(items)


print(next(make([3])))
""",
    "shared_zip_container": "from itertools import repeat\nprint(list(zip(*repeat([1, 2], 2))))\n",
    "shared_zip_extra": "from itertools import repeat\nprint(list(zip([3], *repeat(iter([1, 2]), 2))))\n",
    "shared_zip_not_integer": "from itertools import repeat\nprint(list(zip(*repeat(iter([1, 2]), 0.5))))\n",
    "shared_zip_infinite": "from itertools import repeat\nprint(list(zip(*repeat(iter([1, 2])))))\n",
    "shared_zip_wrong_keyword": "from itertools import repeat\nprint(list(zip(*repeat(iter([1, 2]), 2), stop=True)))\n",
    "shared_zip_local": (
        "from itertools import repeat\n"
        "def run(repeat: int) -> None:\n"
        "    print(list(zip(*repeat(iter([1, 2]), 2))))\n"
        "run(4)\n"
    ),
    "required_next_adapter": "print(next(filter(None, enumerate(map(int, ['1'])))))\n",
    "invalid_call_inside_invalid_range": REQUIRE_INT + "range(1, 2, 3, require_int('x'))\n",
    "tuple_math_bad_repeat": "print((1,) * 1.5)\n",
    "tuple_math_bad_reverse": "print('a' * ('b',))\n",
    "tuple_math_bad_concat": "print(('a',) + ['b'])\n",
    "tuple_math_bad_left": "print([1] + (2,))\n",
    "tuple_math_wrong_repeat": "def f(n: int) -> tuple[int, ...]:\n    return ('x',) * n\nprint(f(3))\n",
    "tuple_math_unknown_index": "def f(n: int) -> int:\n    return ((1, 'two') * n)[n]\nprint(f(1))\n",
    "tuple_math_bad_prefix": "def f(n: int) -> int:\n    return (('k',) + (1,) * n)[0]\nprint(f(1))\n",
    "tuple_math_constant_identity": "a = (1,)\nb = (1,)\nprint(a is b)\n",
    "tuple_math_constant_id": "a = (1,)\nb = (1,)\nprint(id(a) == id(b))\n",
    "tuple_math_saved_send": "from collections.abc import Iterator\ndef values() -> Iterator[int]:\n    for i in range(2):\n        yield i\nsaved = values()\nsaved.send(3)\n",
    "producer_send": "from collections.abc import Iterator\n\ndef bad() -> Iterator[int]:\n    value = yield 1\n    yield value\n\nprint(sum(bad()))\n",
    "producer_changed": "def numbers():\n    yield 3\n    yield 4\nitems = numbers()\nitems = 3\nfor x in items:\n    print(x)\n",
    "producer_conflict": "def mismatch(n):\n    yield n\n    yield \"not an int\"\nprint(sum(mismatch(5)))\n",
    "delegate_wrong_element": """from collections.abc import Iterator
def source(items: list[str]) -> Iterator[int]:
    yield from items
for value in source(["wrong"]):
    print(value)
""",
    "delegate_aliased_iterator": """from collections.abc import Iterator
def source(items: list[int]) -> Iterator[int]:
    other = iter(items)
    yield from other
    yield next(other)
for value in source([4]):
    print(value)
""",
    "producer_delegate": "def nested():\n    yield 1\n    yield from range(2)\nprint(sum(nested()))\n",
    "producer_recursive_no_seed": "def recursion(n: int):\n    for x in recursion(n - 1):\n        yield x\nprint(sum(recursion(3)))\n",
    "producer_handles": "from typing import TextIO\ndef bad():\n    yield open(\"in\", encoding=\"utf-8\")\nfor file in bad():\n    print(file.read())\n",
    "producer_wrong_item": "from collections.abc import Iterator\ndef values() -> Iterator[str]:\n    for i in range(2):\n        if i:\n            yield i\nprint(any(values()))\n",
    "producer_handler": "from collections.abc import Iterator\ndef values() -> Iterator[int]:\n    for i in range(2):\n        try:\n            yield i\n        finally:\n            print(i)\nfor x in values():\n    print(x)\n",
    "sentinel_escaped": "saved = iter(lambda: 'x', 'x')\n",
    "sentinel_types": "for x in iter(lambda: b'x', 'x'):\n    print(x)\n",
    "sentinel_optional_capture": "def f(value: str | None) -> None:\n    if value is not None:\n        for x in iter(lambda: value, ''):\n            value = None\n",
    "sentinel_unbound_iter": "def f() -> None:\n    for x in iter(lambda: '', ''):\n        print(x)\n    iter = 3\nf()\n",
    "sentinel_deleted_capture": "def f() -> None:\n    error = ValueError('first')\n    for i, word in enumerate(iter(lambda: str(error), 'stop')):\n        print(i, word)\n        try:\n            raise ValueError('second')\n        except ValueError as error:\n            pass\nf()\n",
    "chain_heterogeneous": "from itertools import chain\nitems = list(chain([1], ['s']))\n",
    "chain_escaped": "from itertools import chain\nitems = chain([1], [2])\n",
    "chain_from_iterable_escaped": "from itertools import chain\nitems = chain.from_iterable([[1]])\n",
    "chain_from_iterable_keyword": "from itertools import chain\nitems = list(chain.from_iterable(iterable=[[1]]))\n",
    "chain_keyword": "from itertools import chain\nitems = list(chain(source=[1]))\n",
    "max_mixed_values": "print(max(1.0, 2))\n",
    "min_mixed_tuple": "print(min((1.0, 2)))\n",
    "max_mixed_default": "print(max([1.0], default=1))\n",
    "max_generator_default": "print(max((i for i in range(2)), default=0))\n",
    "max_bad_key_order": "print(max([2, 1], key=lambda n: {n}))\n",
    "min_bad_key_arity": "print(min([3, 4], key=lambda x, y: x + y))\n",
    "max_bad_key_default": "print(max([1], key=lambda x: x, default='?'))\n",
    "min_mixed_values": "print(min(1, 2.5))\n",
    "min_default_wrong_return": "def result() -> int:\n    return min(['z'], default='?')\nresult()\n",
    "max_default_wrong_argument": REQUIRE_INT + "max([1], default=require_int('bad'))\n",
    "groupby_stored": "from itertools import groupby\nruns = groupby([1])\n",
    "zip_longest_stored": "from itertools import zip_longest\nsaved = zip_longest([1], [2])\n",
    "batched_wrong_size": "from itertools import batched\nprint(list(batched([1, 2], 'two')))\n",
    "pairwise_stored": "from itertools import pairwise\nsaved = pairwise([1, 2])\n",
    "starmap_arity": "from itertools import starmap\nprint(list(starmap(lambda x: x, [(1, 2)])))\n",
    "starmap_variable_rows": "from itertools import starmap\nprint(list(starmap(lambda x: x, [[1], [2]])))\n",
    "groupby_group_escapes": "from itertools import groupby\nfor key, group in groupby([1]):\n    members = list(group)\n    saved = group\n",
    "groupby_group_delayed": "from itertools import groupby\nfor key, group in groupby([1]):\n    print(key)\n    members = list(group)\n",
    "groupby_group_reused": "from itertools import groupby\nfor key, group in groupby([1]):\n    members = list(group)\n    remainder = list(group)\n",
    "groupby_ambiguous_target": "from itertools import groupby\nfor group, group in groupby([1]):\n    members = list(group)\n",
    "groupby_float_key": "from itertools import groupby\nfor key, group in groupby([0.0]):\n    members = list(group)\n",
    "groupby_file_source": 'from itertools import groupby\nwith open("source", "r", encoding="utf-8") as stream:\n    for key, group in groupby(stream):\n        members = list(group)\n',
    "generator_escaped": "values = (value for value in range(3))\n",
    "named_generator_escaped": "def f():\n    values = (i for i in range(3))\n    return values\n",
    "named_generator_reused": "def f():\n    values = (i for i in range(3))\n    print(any(values))\n    return sum(values)\n",
    "named_generator_alias": "def f():\n    values = (i for i in range(3))\n    alias = values\n    return sum(alias)\n",
    "named_generator_inner": "def f():\n    values = (i for i in range(3))\n    return sum(v for x in range(2) for v in values)\n",
    "named_generator_delayed": "def f():\n    values = (i for i in range(3))\n    print('before')\n    return sum(values)\n",
    "named_generator_shadowed": "def sum(x: int) -> int:\n    return x\ndef f() -> int:\n    values = (i for i in range(3))\n    return sum(values)\nprint(f())\n",
    "shadowed_reducer_call": "def f(min: int) -> int:\n    return min(x for x in range(2))\nprint(f(2))\n",
    "generator_returned": "def values():\n    return (value for value in range(3))\nprint(1)\n",
    "generator_stored": "values = [(value for value in range(3))]\n",
    "generator_argument": "def take(value: int) -> int:\n    return value\nprint(take(value for value in range(3)))\n",
    "generator_target_leaks": "values = list(target for target in range(3))\nprint(target)\n",
    "generator_later_target_unbound": "def bad() -> list[int]:\n    later = 9\n    return list(later for first in range(1) if later > 0 for later in range(2))\nbad()\n",
    "generator_optional_unchecked": REQUIRE_INT + "def bad(values: list[int | None]) -> int:\n    return sum(require_int(value) for value in values)\nbad([None])\n",
    "generator_wrong_context": 'values: list[int] = list(value for value in ["wrong"])\n',
    "generator_dynamic_dead_element": 'print(any(eval("1") for value in range(0)))\n',
    "generator_target_rebound": "print(any((value := 1) for value in range(3)))\n",
    "generator_target_index_walrus": "values = [0, 0]\nsaved = 0\nprint(any(0 for values[(saved := 1)] in [4, 5]))\n",
    "generator_uninitialized_export": "print(any((saved := value) for value in range(0)))\nprint(saved)\n",
    "generator_short_circuit_export": "print(any(value > 0 or (saved := value) > 0 for value in [1]))\nprint(saved)\n",
    "generator_constructor_partial_self": "class Item:\n    value: int\n    def __init__(self) -> None:\n        self.value = sum(self.value + value for value in range(0))\nItem()\n",
    "generator_constructor_partial_source": "class Item:\n    values: list[int]\n    def __init__(self) -> None:\n        self.values = list(self for self in self.values)\nItem()\n",
    "generator_async": "async def bad(values: list[int]):\n    return any(value async for value in values)\n",
    "zip_escaped": "values = zip([1], [2])\n",
    "zip_scalar": "values = list(zip([1], 2))\n",
    "zip_unknown_keyword": "values = list(zip([1], exact=True))\n",
    "zip_iterable_keyword": "values = list(zip(iterable=[1]))\n",
    "zip_duplicate_strict": "values = list(zip([1], strict=True, strict=False))\n",
    "reversed_escaped": "values = reversed([1])\n",
    "reversed_missing": "values = list(reversed())\n",
    "reversed_extra": "values = list(reversed([1], [2]))\n",
    "reversed_keyword": "values = list(reversed(sequence=[1]))\n",
    "reversed_scalar": "values = list(reversed(1))\n",
    "reversed_generator": "values = list(reversed(value for value in range(3)))\n",
    "reversed_zip": "values = list(reversed(zip([1], [2])))\n",
    "reversed_set": "values = list(reversed({1, 2}))\n",
    "reversed_heterogeneous_tuple": 'values = list(reversed((1, "two")))\n',
    "any_missing": "print(any())\n",
    "any_extra": "print(any([1], [2]))\n",
    "any_keyword": "print(any(iterable=[1]))\n",
    "any_scalar": "print(any(1))\n",
    "all_missing": "print(all())\n",
    "all_extra": "print(all([1], [2]))\n",
    "all_keyword": "print(all(iterable=[1]))\n",
    "all_scalar": "print(all(None))\n",
    "any_not_optional_guard": "def bad(value: int | None) -> None:\n    if any(value is not None for index in range(1)):\n        required: int = value\nbad(None)\n",
    "generator_backedge_optional": 'value: str | None = "ok"\nprint(all((value := None) for index in range(2) if len(value) > 0))\n',
    "generator_inner_backedge_optional": 'value: str | None = "ok"\nprint(any((value := None) for outer in range(1) if value is not None for inner in range(2) if len(value) > 0))\n',
    "generator_export_invalidates_optional": "value: int | None = 1\nprint(any((value := None) for index in range(1)))\nrequired: int = value\n",
    "generator_after_start_optional": "value: int | None = None\nprint(sum(((value := None) or 0 for index in [1]), (value := 1)))\nrequired: int = value\n",
    "generator_after_strict_optional": "value: int | None = None\nfor left, right in zip(((value := None) or 0 for index in [1]), [2], strict=(value := 1)):\n    required: int = value\n",
    "generator_suspended_optional": REQUIRE_INT + "value: int | None = 1\nfor result in (require_int(value) + item for outer in [0] if value is not None for item in range(2)):\n    value = None\n",
    "generator_sibling_suspended_optional": REQUIRE_INT + "value: int | None = 1\nfor result, ignored in zip((require_int(value) + item for outer in [0] if value is not None for item in range(2)), ((value := None) for index in range(2))):\n    print(result)\n",
}

OPTIONAL_ADD_ERROR = "TypeError: unsupported operand type(s) for +: 'NoneType' and 'int'"

ERRORS = {
    "generator_add_none": (
        "def bad(values: list[int | None]) -> int:\n    return sum(value + 1 for value in values)\nbad([None])\n",
        OPTIONAL_ADD_ERROR,
    ),
    "generator_export_add_none": (
        "value: int | None = 1\nprint(any((value := None) for index in range(1)))\nprint(value + 1)\n",
        OPTIONAL_ADD_ERROR,
    ),
    "generator_after_start_add_none": (
        "value: int | None = None\nprint(sum(((value := None) or 0 for index in [1]), (value := 1)))\nprint(value + 1)\n",
        OPTIONAL_ADD_ERROR,
    ),
    "generator_after_strict_add_none": (
        "value: int | None = None\nfor left, right in zip(((value := None) or 0 for index in [1]), [2], strict=(value := 1)):\n    print(value + 1)\n",
        OPTIONAL_ADD_ERROR,
    ),
    "generator_resume_add_none": (
        "value: int | None = 1\nfor result in (value + item for outer in [0] if value is not None for item in range(2)):\n    value = None\n",
        OPTIONAL_ADD_ERROR,
    ),
    "generator_sibling_resume_add_none": (
        "value: int | None = 1\nfor result, ignored in zip((value + item for outer in [0] if value is not None for item in range(2)), ((value := None) for index in range(2))):\n    print(result)\n",
        OPTIONAL_ADD_ERROR,
    ),
    "outer_range_before_start": (
        'def start() -> int:\n    print("unexpected start")\n    return 7\nprint(sum((value for value in range(0, 3, 0)), start()))\n',
        "ValueError",
    ),
    "inner_range_after_start": (
        'def start() -> int:\n    print("start")\n    return 7\nprint(sum((inner for outer in range(1) for inner in range(0, 3, 0)), start()))\n',
        "ValueError",
    ),
    "generator_element_failure": (
        "def item(index: int) -> int:\n    print(index)\n    return 10 // (2 - index)\nprint(sum(item(index) for index in range(4)))\n",
        "ZeroDivisionError",
    ),
    "zip_conversion_failure": (
        'def observe(value: int) -> int:\n    print(value)\n    return value\nvalues = list(zip((observe(value) for value in range(3)), map(int, "1x2"), strict=True))\n',
        "ValueError",
    ),
    "reversed_zero_step": (
        'print("before")\nvalues = list(reversed(range(0, 3, 0)))\n',
        "ValueError",
    ),
}


if __name__ == "__main__":
    main(
        fixtures=FIXTURES,
        rejections=REJECTED,
        imported_rejections={},
        errors=ERRORS,
        label="iterator pipeline",
        description=__doc__,
    )
