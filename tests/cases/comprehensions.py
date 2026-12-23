# Compare eager typed comprehensions with CPython, including failure cleanup.

#--- method_helper_recursion
#: compiles
class Item:
    def __init__(self) -> None:
        pass
    def values(self) -> list[int]:
        return [self.values()[0] for index in range(0)]
Item().values()

#--- inactive_helper_recursion
#: compiles
import helper
print(1)
#+++ helper.py
def first(value: int) -> list[int]:
    return [second(value) for item in range(0)]
def second(value: int) -> int:
    return first(value)[0]
if __name__ == '__main__':
    values = [first(index) for index in range(0)]

#--- callee_changes_between_iterations
def custom(text: str) -> int:
    return -7

for word in ["a", "b"]:
    print([len(text) for text in [word]])  # error: cannot determine which binding of 'len' this read uses
    len = custom

#--- continue_rebinds_callee_in_finally
for word in ["a", "b"]:
    try:
        print([ord(char) for char in word])  # error: cannot determine which binding of 'ord' this read uses
        continue
    finally:
        ord = len

#--- heterogeneous_source
values = [value for value in [1, "wrong"]]  # error: incompatible list elements

#--- readonly_sequence_alias
from typing import Sequence
def leak(xs: Sequence[int]) -> None:
    alias = xs  # error: a Sequence parameter supports iteration, map(str, ...), len, and read-only indexing
    alias[0] = 1

#--- wrong_tuple_sequence_element
from typing import Sequence
def read(xs: Sequence[int]) -> int:
    return xs[0]
print(read(('s',)))  # error: expected list[int], got tuple[str]

#--- empty_sequence_default_index
from typing import Sequence
def observe(xs: Sequence[int] = ()) -> int:
    return xs[0]  # error: a Sequence parameter with an empty tuple default supports iteration, map(str, ...), and len

#--- async_comprehension
async def collect(values: list[int]) -> list[int]:
    return [value async for value in values]  # error: asynchronous iteration requires a suspended frame

#--- wrong_empty_element
values: list[int] = [{} for value in range(0)]  # error: expected int, got dict[int, int]

#--- annotated_heterogeneous_source
values: list[int] = [value for value in [1, "wrong"]]  # error: expected int, got object value

#--- bool_dict_key
values = {True: value for value in range(3)}  # error: dictionary keys must be int, str, bytes, Path, or immutable scalar tuples

#--- bool_set_element
values = {True for value in range(3)}  # error: set elements must be int, str, bytes, Path, or immutable scalar tuples

#--- shadow_static_call
def step(value: int) -> int:
    return value + 1
values = [step(1) for step in range(3)]  # error: rebinding a builtin, definition, or imported module is unsupported

#--- dict_key_invalidates_field
from dataclasses import dataclass
@dataclass
class Row:
    tag: str | None
def invalidate(row: Row) -> int:
    row.tag = None
    return 1
def select(rows: list[Row]) -> dict[int, str]:
    return {invalidate(r): r.tag for r in rows if r.tag is not None}  # error: expected str, got str | None
