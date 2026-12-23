# Compare immediate lazy iterator pipelines and their observable effects.

#--- generator_resume_add_none
#: raises TypeError: unsupported operand type(s) for +: 'NoneType' and 'int'
value: int | None = 1
for result in (value + item for outer in [0] if value is not None for item in range(2)):
    value = None

#--- required_next_adapter
print(next(filter(None, enumerate(map(int, ['1'])))))  # error: next without a default cannot preserve StopIteration through this adapter. Use a direct map/filter chain or pass a default

#--- producer_escape
from collections.abc import Iterator
def values() -> Iterator[int]:
    for i in range(2):
        yield i
saved = values()  # error: generator functions require direct iteration

#--- producer_handler
from collections.abc import Iterator
def values() -> Iterator[int]:  # error: a generator requires a single terminal for loop with a final yield of a value
    for i in range(2):
        try:
            yield i
        finally:
            print(i)
for x in values():
    print(x)

#--- sentinel_escaped
saved = iter(lambda: 'x', 'x')  # error: iter has no fixed native implementation for these operands

#--- sentinel_types
for x in iter(lambda: b'x', 'x'):  # error: iter requires a producer and sentinel of the same exact str or bytes type
    print(x)

#--- sentinel_unbound_iter
def f() -> None:
    for x in iter(lambda: '', ''):  # error: cannot determine which binding of 'iter' this read uses
        print(x)
    iter = 3
f()

#--- sentinel_deleted_capture
def f() -> None:
    error = ValueError('first')
    for i, word in enumerate(iter(lambda: str(error), 'stop')):  # error: iterator may read 'error' after the loop body deletes it
        print(i, word)
        try:
            raise ValueError('second')
        except ValueError as error:
            pass
f()

#--- chain_heterogeneous
from itertools import chain
items = list(chain([1], ['s']))  # error: expected int, got str

#--- chain_from_iterable_keyword
from itertools import chain
items = list(chain.from_iterable(iterable=[[1]]))  # error: keyword arguments are unsupported for this builtin

#--- groupby_stored
from itertools import groupby
runs = groupby([1])  # error: groupby requires direct for iteration with an immediate list(group)

#--- zip_longest_stored
from itertools import zip_longest
saved = zip_longest([1], [2])  # error: zip_longest requires immediate iteration

#--- batched_wrong_size
from itertools import batched
print(list(batched([1, 2], 'two')))  # error: expected int, got str

#--- pairwise_stored
from itertools import pairwise
saved = pairwise([1, 2])  # error: this itertools iterator requires an immediate consumer such as for or list

#--- starmap_arity
from itertools import starmap
print(list(starmap(lambda x: x, [(1, 2)])))  # error: lambda parameter count does not match its Callable context

#--- starmap_variable_rows
from itertools import starmap
print(list(starmap(lambda x: x, [[1], [2]])))  # error: starmap requires fixed tuple items

#--- groupby_group_escapes
from itertools import groupby
for key, group in groupby([1]):
    members = list(group)
    saved = group  # error: local may be uninitialized on this path

#--- groupby_group_delayed
from itertools import groupby
for key, group in groupby([1]):
    print(key)  # error: a groupby loop must first iterate over its group or consume list(group)
    members = list(group)

#--- groupby_ambiguous_target
from itertools import groupby
for group, group in groupby([1]):
    members = list(group)  # error: groupby requires distinct key and group names

#--- groupby_float_key
from itertools import groupby
for key, group in groupby([0.0]):  # error: groupby keys require exact immutable scalar equality
    members = list(group)

#--- groupby_file_source
from itertools import groupby
with open("source", "r", encoding="utf-8") as stream:
    for key, group in groupby(stream):  # error: groupby does not support source iterators that can own files or dynamic callbacks
        members = list(group)

#--- named_generator_reused
def f():
    values = (i for i in range(3))  # error: consume this generator expression directly or assign a fresh function local used only by the next generator, for loop, sum, any, or all
    print(any(values))
    return sum(values)

#--- named_generator_shadowed
def sum(x: int) -> int:
    return x
def f() -> int:
    values = (i for i in range(3))  # error: consume this generator expression directly or assign a fresh function local used only by the next generator, for loop, sum, any, or all
    return sum(values)
print(f())

#--- generator_later_target_unbound
def bad() -> list[int]:
    later = 9
    return list(later for first in range(1) if later > 0 for later in range(2))  # error: comprehension local may be uninitialized on this path
bad()

#--- generator_dynamic_dead_element
print(any(eval("1") for value in range(0)))  # error: builtins.eval cannot execute Python source at runtime

#--- generator_target_rebound
print(any((value := 1) for value in range(3)))  # error: SyntaxError: assignment expression cannot rebind comprehension iteration variable 'value'

#--- generator_target_index_walrus
values = [0, 0]
saved = 0
print(any(0 for values[(saved := 1)] in [4, 5]))  # error: SyntaxError: comprehension inner loop cannot rebind assignment expression target 'saved'

#--- generator_async
async def bad(values: list[int]):
    return any(value async for value in values)  # error: asynchronous generator expressions are unsupported

#--- zip_escaped
values = zip([1], [2])  # error: iterator values require an immediate for, comprehension, list, sum, any, or all consumer

#--- zip_iterable_keyword
values = list(zip(iterable=[1]))  # error: zip accepts positional iterables and optional strict=

#--- reversed_missing
values = list(reversed())  # error: reversed requires one positional sequence

#--- reversed_set
values = list(reversed({1, 2}))  # error: reversed requires a list, tuple, string, bytes, or range

#--- reversed_heterogeneous_tuple
values = list(reversed((1, "two")))  # error: iteration requires a concrete container, homogeneous tuple, string, bytes, or range

#--- any_missing
print(any())  # error: any and all require one positional iterable

#--- generator_inner_backedge_optional
value: str | None = "ok"
print(any((value := None) for outer in range(1) if value is not None for inner in range(2) if len(value) > 0))  # error: `len()` cannot take `None`

#--- generator_after_start_optional
value: int | None = None
print(sum(((value := None) or 0 for index in [1]), (value := 1)))
required: int = value  # error: expected int, got int | None

#--- generator_after_strict_optional
value: int | None = None
for left, right in zip(((value := None) or 0 for index in [1]), [2], strict=(value := 1)):
    required: int = value  # error: expected int, got int | None

#--- generator_suspended_optional
def require_int(value: int) -> int:
    return value
value: int | None = 1
for result in (require_int(value) + item for outer in [0] if value is not None for item in range(2)):  # error: expected int, got int | None
    value = None
