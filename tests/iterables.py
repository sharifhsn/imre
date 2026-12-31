"""Compare concrete iterable consumers, lazy conversion, and iterator ownership."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from assignments import main

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "iterables"

REJECTED = {
    "distance_strings": 'from math import dist\nprint(dist(["1"], ["2"]))\n',
    "fsum_strings": 'from math import fsum\nprint(fsum(["1.0"]))\n',
    "hypot_complex": "from math import hypot\nprint(hypot(1j, 3))\n",
    "product_unknown_length_float_return": (
        "from math import prod\n"
        "def multiply(a: list[float]) -> float:\n"
        "    return prod(a)\n"
        "print(multiply([]))\n"
    ),
    # A range's stored bounds are not tuple elements for the numeric literal shortcut.
    "sumprod_range": "from math import sumprod\nprint(sumprod(range(3), [10, 20, 30]))\n",
    "sumprod_unknown_length_unconditional_float_return": (
        "from math import sumprod\n"
        "def dot(a: list[float], b: list[float]) -> float:\n"
        "    return sumprod(a, b)\n"
        "print(dot([1.0], [2.0]))\n"
    ),
    "ndiff_escape": 'from difflib import ndiff\nrows = ndiff(["a"], ["b"])\n',
    "ndiff_element_type": 'from difflib import ndiff\nrows = list(ndiff([1], [2]))\n',
    "producer_method_wrong": 'from collections.abc import Iterator\nclass Rows:\n    def entries(self) -> Iterator[str]:\n        yield 4\nprint(list(Rows().entries()))\n',
    "producer_method_finally": 'from collections.abc import Iterator\nclass Rows:\n    def entries(self) -> Iterator[int]:\n        try:\n            yield 4\n        finally:\n            print("closed")\nprint(list(Rows().entries()))\n',
    "producer_method_alias": 'from collections.abc import Iterator\nclass Rows:\n    def entries(self) -> Iterator[int]:\n        yield 4\n        yield from self.other\nprint(list(Rows().entries()))\n',
    "generator_mapping_alias": 'from collections.abc import Iterator\nclass Example:\n    def __init__(self) -> None:\n        self.rows: dict[str, int] = {"a": 1}\n    def rows_view(self) -> Iterator[tuple[str, int]]:\n        yield from self.rows.items()\nprint(len(list(Example().rows_view())))\n',
    "generator_early_return": 'from collections.abc import Iterator\nclass Example:\n    def __init__(self) -> None:\n        pass\n    def values(self, stop: bool) -> Iterator[int]:\n        if stop:\n            return [2]\n        yield from [1]\nprint(len(list(Example().values(True))))\n',
    "list_scalar": "print(len(list(1)))\n",
    "list_none": "print(len(list(None)))\n",
    "list_extra": "values = list([1], [2])\n",
    "list_keyword": "values = list(iterable=[1])\n",
    "list_heterogeneous_without_context": 'values = list((1, "two"))\n',
    "list_wrong_context": "values: list[str] = list([1])\n",
    "list_optional_source": "def take(values: list[int] | None) -> None:\n    result = list(values)\n",
    "sum_missing": "print(sum())\n",
    "sum_extra": "print(sum([1], 2, 3))\n",
    "sum_strings": 'print(sum("12"))\n',
    "sum_unknown_length_unconditional_float_return": (
        "def total(a: list[float]) -> float:\n"
        "    return sum(a)\n"
        "print(total([]))\n"
    ),
    "sum_bools": "print(sum([True, False]))\n",
    "sum_float_generator": "print(sum(float(i) for i in [1]))\n",
    "sum_bool_generator_wrong_start": "print(sum((i > 0 for i in [1]), start=True))\n",
    "sum_tuple_mixed": "print(sum((1, True)))\n",
    "sum_pairs": "print(sum(enumerate([1])))\n",
    "sum_empty_strings": "values: list[str] = []\nprint(sum(values))\n",
    "sum_bool_start": "print(sum([1], True))\n",
    "sum_float_start": "print(sum([1], 1.0))\n",
    "sum_string_start": 'print(sum([1], "1"))\n',
    "sum_iterable_keyword": "print(sum(iterable=[1]))\n",
    "sum_unknown_keyword": "print(sum([1], initial=2))\n",
    "sum_duplicate_start": "print(sum([1], 2, start=3))\n",
    "map_wrong_callback": "values = list(map(len, [1]))\n",
    "map_missing_source": "values = list(map(int))\n",
    "map_extra_source": 'values = list(map(int, "12", "34"))\n',
    "map_keyword": 'values = list(map(int, iterable="12"))\n',
    "map_bytes_elements": 'values = list(map(int, [b"1"]))\n',
    "map_none_elements": "values = list(map(int, [None]))\n",
    "map_tuple_elements": "values = list(map(int, [(1, 2)]))\n",
}

ERRORS = {
    "list_zero_step": (
        'print("before")\nvalues = list(range(0, 3, 0))\n',
        "ValueError",
    ),
    "sum_range_before_start": (
        'def start() -> int:\n    print("must not run")\n    return 1\nprint("before")\nprint(sum(range(0, 3, 0), start()))\n',
        "ValueError",
    ),
    "map_range_before_start": (
        'def start() -> int:\n    print("must not run")\n    return 1\nprint("before")\nprint(sum(map(int, range(0, 3, 0)), start()))\n',
        "ValueError",
    ),
    "map_conversion_after_start": (
        'def start() -> int:\n    print("start evaluated")\n    return 1\nprint("before")\nprint(sum(map(int, "1x"), start()))\n',
        "ValueError",
    ),
    "start_failure_before_conversion": (
        'def source() -> list[str]:\n    print("source evaluated")\n    return ["bad"]\ndef start() -> int:\n    print("start evaluated")\n    raise ValueError("start failure")\nprint(sum(map(int, source()), start()))\n',
        "ValueError",
    ),
}


if __name__ == "__main__":
    main(
        fixtures=FIXTURES,
        rejections=REJECTED,
        imported_rejections={},
        errors=ERRORS,
        label="iterable consumer",
        description=__doc__,
    )
