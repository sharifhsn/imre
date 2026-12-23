# Compare closed-program signature inference and its exact-type boundaries.

#--- optional_unchecked_loop
#: raises TypeError
def f():
    i = None
    for i, item in enumerate(range(0)): pass
    return i + 1
f()

#--- inferred_failure
#: raises ValueError
def parse(value):
    print("before conversion")
    return int(value)
print(parse("bad"))

#--- mixed_list_bucket
d = {}
d["x"] = []
d["x"].append("first")
alias = d["x"]
alias.append(9)  # error: expected str, got int

#--- optional_mixed_loop
def f():
    i = None
    for i, x in enumerate(["one"]): pass  # error: expected None, got int
    for j, i in enumerate(["one"]): pass
    print(i)
f()

#--- handler_may_return
import sys
def stop(flag):
    if flag:
        return
    sys.exit(1)
def f():
    try:
        value = int("bad")
    except Exception:
        stop(True)
    print(value)  # error: local may be uninitialized on this path
f()

#--- mixed_intersection
KNOWN = {"a"}
def matches(rows) -> list[str]:
    words = set()
    for row in rows:
        fields = row.split()
        if fields:
            words.add(fields[-1])
    alias = words
    alias.add(9)  # error: this operation needs a fixed type. Use separate variables for different types
    return sorted(words & KNOWN)
print(matches(["a"]))

#--- conflicting_returns
def choose(flag: bool):
    if flag:
        return 1
    return "one"  # error: incompatible return types in `choose`
choose(True)

#--- conflicting_row_writes
def row(text):
    return text.split()
def collect(text):
    rows = []
    rows.append(row(text))
    rows.append([1])  # error: this operation needs a fixed type. Use separate variables for different types
collect("a b")

#--- finally_loop_rebind
def f(xs: list[str]) -> None:
    x = 1
    try:
        for x in xs:  # error: expected int, got str
            print(x)
    finally:
        print(x)
f([])

#--- captured_loop_rebind
def f() -> None:
    x = 1
    it = (str(x) + "!" for i in range(3))
    for x in it:  # error: expected int, got str
        print(x)
f()

#--- dead_mixed_append
items = []
items.append(1)
if False:
    items.append("one")  # error: this operation needs a fixed type. Use separate variables for different types

#--- unused_keyword_parameter
def unused(*, value):  # error: cannot infer parameter "value". Add an annotation or a concrete direct call
    return 1

#--- conflicting_unused_parameter
def ignore(value):
    pass
ignore(1)
ignore("one")  # error: parameter 'value' of 'ignore' needs one native type across calls (expected int, got str). Use the same type at every call or split the implementation

#--- conflicting_default
def identity(value=1):
    return value
identity("one")  # error: parameter 'value' of 'identity' needs one native type across calls (expected int, got str). Use the same type at every call or split the implementation

#--- conflicting_bool_default
def identity(value=False):
    return value
identity(1)  # error: parameter 'value' of 'identity' needs one native type across calls (expected bool, got int). Use the same type at every call or split the implementation

#--- conflicting_method_calls
class Cell:
    value: int
    def __init__(self, value):
        self.value = value
    def take(self, value):
        pass
cell = Cell(1)
cell.take(1)
cell.take(False)  # error: parameter 'value' of 'take' needs one native type across calls (expected int, got bool). Use the same type at every call or split the implementation

#--- conflicting_items_consumer_calls
class Box:
    marker: int
    def __init__(self, marker: int) -> None:
        self.marker = marker
    def items(self, value):
        return [value]
box = Box(1)
first = [*box.items(2)]
second = [*box.items("wrong")]  # error: parameter 'value' of 'items' needs one native type across calls (expected int, got str). Use the same type at every call or split the implementation

#--- explicit_none_default
def take(value: None = None):
    return value
take("word")  # error: expected None, got str

#--- direct_cycle
def recurse(value):  # error: cannot infer function return type. Add a return annotation
    return recurse(value)
recurse(1)

#--- inferred_constructor_returns_value
class Cell:
    value: int
    def __init__(self):
        self.value = 1
        return 1  # error: __init__ must contain only straight-line local and self.field assignments, assertions, docstrings, or pass
Cell()

#--- unused_imported_ambiguity
from helper import known
print(known())
#+++ helper.py
def known():
    return 1
def unused(value):  # error: cannot infer parameter "value". Add an annotation or a concrete direct call
    return 1
