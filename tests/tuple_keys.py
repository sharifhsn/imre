"""Compare immutable tuple hashing, equality, and stable ordering with CPython."""

from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import assignments

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "tuple_keys"
REJECTED = {
    "prefix_incompatible": 'def f(a: tuple[int, str], b: tuple[str]) -> bool:\n    return a < b',
    "prefix_optional": 'def f(a: tuple[int | None, str], b: tuple[int | None]) -> bool:\n    return a >= b',
    "mutable_key": 'values: dict[tuple[list[int]], int] = {}',
    "mutable_nested_key": 'values: set[tuple[int, tuple[dict[str, int]]]] = set()',
    "float_key": 'values: dict[tuple[float], int] = {}',
    "record_key": 'class Item:\n    value: int\n    def __init__(self, value: int) -> None:\n        self.value = value\nvalues: dict[tuple[Item], int] = {}',
    "nullable_order": 'values: list[tuple[int | None]] = [(None,), (1,)]\nsorted(values)',
    "nested_float_order": 'sorted([((1.0,),), ((2.0,),)])',
    "mutable_order": 'sorted([([1],), ([2],)])',
    "mixed_key_shape": 'values: dict[tuple[int, str], int] = {(1, "one"): 1}\nvalues[("one", 1)] = 2',
    "tuple_mutation": 'value = (1, "one")\nvalue[0] = 2',
    "list_compare_mutable": 'a = [([1],)]\nprint(a == a)',
    "list_compare_float": 'a = [(1.0,)]\nprint(a == a)',
    "list_compare_order": 'a = [(1,)]\nprint(a < a)',
    "typed_tuple_default_order": 'from typing import NamedTuple\nclass T(NamedTuple):\n    a: str = ""\n    b: int',
    "typed_tuple_mutable_default": 'from typing import NamedTuple\nclass T(NamedTuple):\n    a: list[int] = []',
    "typed_tuple_wrong_layout": 'from typing import NamedTuple\nclass T(NamedTuple):\n    a: str\nprint(T(1))',
    "typed_tuple_recursive": 'from typing import NamedTuple\nclass T(NamedTuple):\n    a: "T"',
    "runtime_type_alias": 'type T = tuple[int, int]\nprint(T.__value__)',
}

if __name__ == "__main__":
    assignments.main(fixtures=FIXTURES, rejections=REJECTED, imported_rejections={}, errors={}, label="tuple keys", description=__doc__)
