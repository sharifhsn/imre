# Check typed container semantics against CPython at O0/O3, optionally with ASan.

#--- dict_missing_delete
#: raises KeyError
values: dict[int, int] = {}
del values[1]

#--- dict_assignment_rhs_before_receiver_failure
#: raises ZeroDivisionError
def receiver() -> dict[str, int]:
    print("receiver must not run")
    return {}
def rhs() -> int:
    print("rhs")
    return 1 // 0
receiver()["key"] = rhs()

#--- index_proof_divisor_loop_zero
#: raises ZeroDivisionError
divisor = 1
for turn in range(2):
    if turn == 1:
        divisor = 0
    print(7 // divisor)

#--- tuple_unused_element_error
#: raises ZeroDivisionError
def broken() -> tuple[int, int]:
    return (7, 1 // 0)
print("before")
pair = broken()
print(pair[0])

#--- empty_nested_pop
#: raises IndexError
values: list[list[str]] = []
values.pop()

#--- set_intersection_many
print(len({1}.intersection([1], [2])))  # error: intersection: supported set methods are add(value), discard(value), update(other_set) and intersection(iterable)

#--- heap_mismatched_item
import heapq
heapq.heappush([1], "a")  # error: expected int, got str

#--- heap_callback
import heapq
print(heapq.nsmallest(1, [1, 2], key=abs))  # error: native heapq selection requires key=None

#--- nested_list_incompatible_write
def f(labels: list[str]) -> None:
    groups = [[] for _ in range(2)]
    for label in labels:
        groups[0].append(label)
    groups[1].append(42)  # error: expected str, got int

f(["foo"])

#--- heap_float_merge
import heapq
print(list(heapq.merge([(1.0, 2)])))  # error: heapq requires an exact list of ordered scalar or flat tuple elements. Float elements or fields are supported only by in-place heap operations

#--- heap_merge_mixed
import heapq
print(list(heapq.merge([1], ["a"])))  # error: heapq.merge requires matching list types

#--- mixed_elements
values = ["text", 1]  # error: this operation needs a fixed type. Use separate variables for different types
print(values)

#--- deque_ordering
from collections import deque
a, b = deque([2]), deque([2, 3])
print(a < b, a <= b, b > a, b >= a)  # error: collections.deque ordering has no fixed native implementation for these operands. Rewrite this operation with supported concrete types

#--- saved_deque_comparison
from collections import deque
less = deque.__lt__  # error: collections.deque.__lt__ has no fixed native implementation for these operands. Rewrite this operation with supported concrete types
a, b = deque([1]), deque([2])
print(less(a, b), a.__ge__(b))

#--- set_empty_without_context
values = set()  # error: set has no fixed native implementation for these operands. Use a typed set, for example values: set[int] = set()
print(type(values) is set, len(values))

#--- set_iterable_constructor
values: set[int] = set([1, 2])
print(type(values) is set, sorted(values))  # error: type has no fixed native implementation for these operands. Rewrite this operation with supported concrete types

#--- dict_keys_view_escape
values = {"one": 1}
view = values.keys()  # error: dictionary view has no fixed native implementation for these operands. Rewrite this operation with supported concrete types
values["one"] = 2
print(view.mapping["one"])

#--- saved_dict_view_method
owner = {"one": 1}
items = owner.items  # error: bound dictionary view method has no fixed native implementation for these operands. Rewrite this operation with supported concrete types
owner = {"two": 2}
print(items().mapping["one"])

#--- dict_getitem_callback
#: error unittest/__init__.py:18: use a pass-only body or a fixed initializer with one call to super().__init__()
import unittest
case = unittest.TestCase()
d = {"a": 4}
print(d.__getitem__("a"))
case.assertRaises(KeyError, d.__getitem__, "absent")
case.assertRaises(TypeError, d.__getitem__)
case.assertRaises(TypeError, d.__getitem__, "a", "b")

#--- iteration_heterogeneous_tuple
for value in (1, "two"):  # error: this operation needs a fixed type. Use separate variables for different types
    print(value)
    print(type(value).__name__)

#--- deepcopy_explicit_memo
from copy import deepcopy
x = [1]
memo: dict[int, list[int]] = {}
y = deepcopy(x, memo)  # error: deepcopy requires an implicit memo or literal None

#--- deepcopy_live_resource
from copy import deepcopy
with open('input.txt') as f:
    x = deepcopy([f])  # error: deepcopy requires a closed container graph with atomic keys and supported leaf types

#--- deepcopy_declared_cycle
from copy import deepcopy
x: list[int] = []
x.append(x)  # error: expected int, got list[int]
y = deepcopy(x)

#--- namedtuple_private_field
from collections import namedtuple
Pair = namedtuple("Pair", "_x")  # error: invalid or repeated namedtuple name or field

#--- namedtuple_missing_argument
from collections import namedtuple
Pair = namedtuple("Pair", "x y")
print(Pair(1))  # error: missing namedtuple field argument

#--- namedtuple_repeated_argument
from collections import namedtuple
Pair = namedtuple("Pair", "x")
print(Pair(1, x=2))  # error: multiple values for namedtuple field

#--- namedtuple_wrong_annotated_class
from collections import namedtuple
A = namedtuple("A", "x")
B = namedtuple("B", "x")
def f() -> A:  # error: inferred value must be an instance of the annotated namedtuple
    return B(1)
print(f().x)

#--- counter_wrong_key
from collections import Counter
c = Counter[int]()
c.update(['str'])  # error: expected int, got str

#--- counter_wrong_generic
from collections import Counter
c = Counter[bytes]()  # error: Counter keys must be str or int

#--- counter_plain_dict
from collections import Counter
c: Counter[str] = {'key': 1}  # error: expected Counter[str], got dict[str, int]

#--- counter_schema
from collections import Counter
from dataclasses import dataclass
from imre.json import decode
@dataclass
class Box:
    counts: Counter[str]  # error: JSON schemas require ordinary dictionaries
box = decode("{}", Box)

#--- set_copy_wrong_element
original = {1, 2}
values: set[str] = set(original)  # error: expected set[str], got set[int]

#--- set_bool_annotation
values: set[bool] = set()  # error: set elements must be int, str, bytes, Path, or immutable scalar tuples

#--- set_mixed_literal
values: set[int] = {1, "one"}  # error: expected int, got str

#--- set_bool_int_membership
values = {1}
print(True in values)  # error: expected int, got bool

#--- set_add_arity
values = {1}
values.add(2, 3)  # error: add: supported set methods are add(value), discard(value), update(other_set) and intersection(iterable)

#--- set_discard_arity
values = {1}
values.discard()  # error: discard: supported set methods are add(value), discard(value), update(other_set) and intersection(iterable)

#--- set_update_iterable
values = {1}
values.update([2])  # error: expected set[int], got list[int]

#--- set_update_arity
values = {1}
values.update({2}, {3})  # error: update: supported set methods are add(value), discard(value), update(other_set) and intersection(iterable)

#--- defaultdict_requires_factory
from collections import defaultdict
a: defaultdict[str, list[int]] = defaultdict()  # error: only defaultdict(list) with a typed list value is supported

#--- defaultdict_ambiguous
from collections import defaultdict
a = defaultdict(list)  # error: cannot infer defaultdict(list) key and item types. Annotate with defaultdict[Key, list[Item]]
print(len(a))

#--- defaultdict_inferred_wrong_entry
from collections import defaultdict
a = defaultdict(list)
a[1].append("x")
a[2].append(3)  # error: expected str, got int

#--- defaultdict_wrong_value
from collections import defaultdict
a: defaultdict[str, int] = defaultdict(list)  # error: defaultdict requires a typed list value

#--- defaultdict_plain_dict
from collections import defaultdict
a: defaultdict[str, list[int]] = dict()  # error: expected defaultdict[str, list[int]], got dict[str, list[int]]

#--- set_mixed_equality
left = {1}
right = {"1"}
print(left == right)  # error: expected set[int], got set[str]

#--- set_index
values = {1}
print(values[0])  # error: indexing requires a typed list or fixed tuple

#--- set_index_write
values = {1}
values[0] = 2  # error: indexed assignment requires a mutable typed list or dictionary

#--- set_optional_receiver
def add(values: set[int] | None) -> None:
    values.add(1)  # error: add has no fixed native implementation for these operands. Rewrite this operation with supported concrete types

#--- set_optional_membership
def has(values: set[int] | None) -> bool:
    return 1 in values  # error: membership requires a concrete dictionary or set

#--- dict_empty_wrong_context
values: set[int] = {}  # error: expected set[int], got dict[int, int]

#--- dict_empty_constructor_without_context
values = dict()  # error: an empty dictionary requires a concrete dict[K, V] context

#--- dict_bool_int_membership
values = {1: 2}
print(True in values)  # error: expected int, got bool

#--- dict_none_get_wrong_default
values: dict[str, None] = {"none": None}
values.get("none", 1)  # error: expected None, got int

#--- dict_popitem_with_arg
values = {"x": 1}
values.popitem(1)  # error: dict.popitem() takes no arguments

#--- dict_get_wrong_arity
values = {"one": 1}
values.get("one", 2, 3)  # error: supported dictionary methods are clear(), copy(), update(), get(key[, default]), pop(key[, default]), popitem() on plain dictionaries, loop-head items(), and keys() in a key union

#--- dict_get_without_narrowing
values = {"one": 1}
required: int = values.get("one")  # error: expected int, got int | None

#--- dict_string_augmented_assignment
values = {1: "one"}
values[1] += "two"  # error: augmented items require int or float storage

#--- dict_items_arguments
values = {"one": 1}
for key, value in values.items(1):  # error: dict.items() takes no arguments
    pass

#--- dict_invariant_values
def use(values: dict[str, int | None]) -> None:
    values["none"] = None
values: dict[str, int] = {"one": 1}
use(values)  # error: expected dict[str, int | None], got dict[str, int]

#--- iteration_range_tuple_target
for (value,) in range(2):  # error: range target must be a name
    pass

#--- iteration_enumerate_arity
for index, value in enumerate([1], 0, 1):  # error: enumerate requires an iterable and an optional positional integer start
    pass

#--- concat_mixed_lists
values = [1] + ["text"]  # error: expected list[int], got list[str]

#--- wrong_empty_context
def values() -> list[str]:
    return [[], []]  # error: expected str, got list[int]

#--- invariant_lists
def append_none(values: list[str | None]) -> None:
    values.append(None)
values: list[str] = ["x"]
append_none(values)  # error: expected list[str | None], got list[str]

#--- wrong_nominal_element
class Item:
    name: str
    def __init__(self, name: str) -> None:
        self.name = name

class Other:
    name: str
    def __init__(self, name: str) -> None:
        self.name = name
items: list[Item] = []
items.append(Other("same layout"))  # error: expected main.Item, got main.Other

#--- wrong_nominal_alias
class Item:
    name: str
    def __init__(self, name: str) -> None:
        self.name = name

items: list[Item] = [Item("x")]
alias = items
alias[0] = "wrong"  # error: expected main.Item, got str

#--- variable_tuple_index
pair: tuple[str, int] = ("x", 1)
index = 0
print(pair[index])  # error: a runtime tuple index requires one concrete element type

#--- optional_or_true_has_no_fact
def use(value: int | None, flag: bool) -> int:
    if value is not None or flag:
        return value  # error: expected int, got int | None
    return 0
use(None, True)

#--- optional_while_condition_backedge
def use(value: int | None) -> None:
    if value is not None:
        while value > 0:  # error: expected int | None, got int
            value = None
use(1)

#--- readonly_view
#: why Exported numeric views must stay writable, contiguous and aligned for their native format.
v = memoryview(b"12345678").cast("d")  # error: memoryview requires a writable native float array

#--- strided_view
from array import array
a = array("f", [1.0, 2.0])
v = memoryview(a)[::2]  # error: slicing requires a concrete list, string, or bytes

#--- readonly_alias
from array import array
a = array("f", [1.0, 2.0])
v = memoryview(a).toreadonly()  # error: numeric view of array('f').toreadonly has no fixed native implementation for these operands. Rewrite this operation with supported concrete types

#--- reinterpreted_floats
from array import array
a = array("f", [1.0, 2.0])
v = memoryview(a).cast("B").cast("d")  # error: numeric cast must match the statically known backing array typecode

#--- erased_float_width
from array import array
a = array("f", [1.0, 2.0])

def widen(v: memoryview) -> memoryview[float]:
    return v.cast("d")  # error: numeric cast must match the statically known backing array typecode
b = widen(memoryview(a).cast("B"))

#--- foreign_byte_order
from array import array
a = array("f", [1.0, 2.0])
v = memoryview(a).cast("B").cast(">f")  # error: native cast requires the literal format 'B', 'f' or 'd'

#--- array_resize
from array import array
a = array("f", [1.0, 2.0])
a.append(3.0)  # error: array('f').append has no fixed native implementation for these operands. Rewrite this operation with supported concrete types

#--- array_dynamic_typecode
import sys
from array import array
a = array("f", [1.0, 2.0])
b = array(sys.argv[1], [0.0])  # error: native array requires the literal typecode 'f' or 'd'

#--- array_comparison
from array import array
a = array("f", [1.0, 2.0])
print(a == a)  # error: unsupported comparison for these types

#--- array_nested_repr
#: error imre: main.py:native array('f') does not support storage in a container
from array import array
a = array("f", [1.0, 2.0])
print([a])

#--- array_hash
from array import array
a = array("f", [1.0, 2.0])
print(hash(a))  # error: hash requires str, bytes, Fraction, or an imre.struct value

#--- view_bool
#: error imre: main.py:native numeric view of array('f') does not support truth testing (use len)
from array import array
a = array("f", [1.0, 2.0])
print(bool(memoryview(a)))
