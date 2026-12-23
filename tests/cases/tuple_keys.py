# Compare immutable tuple hashing, equality, and stable ordering with CPython.

#--- mixed_key_shape
values: dict[tuple[int, str], int] = {(1, "one"): 1}
values[("one", 1)] = 2  # error: expected int, got str

#--- list_compare_mutable
a = [([1],)]
print(a == a)  # error: container and optional value comparisons are unsupported

#--- list_compare_order
a = [(1,)]
print(a < a)  # error: unsupported comparison for these types

#--- typed_tuple_default_order
from typing import NamedTuple
class T(NamedTuple):
    a: str = ""
    b: int  # error: required NamedTuple field follows a default

#--- typed_tuple_mutable_default
#: error imre: 3:20: Imre: defaults must be int, float, bool, str, bytes, or None literals; numbers may have one sign
from typing import NamedTuple
class T(NamedTuple):
    a: list[int] = []

#--- typed_tuple_recursive
from typing import NamedTuple
class T(NamedTuple):
    a: "T"  # error: NamedTuple fields require an already resolved layout

#--- runtime_type_alias
type T = tuple[int, int]  # error: type alias declaration has no fixed native implementation for these operands
print(T.__value__)
