# Compare assignment expression evaluation, scope, flow, and ownership with CPython.

#--- rhs_failure
#: raises ZeroDivisionError
print("start")
print((saved := 1 // 0))

#--- recursive_comprehension
#: compiles
def recurse() -> list[int]:
    saved = 0
    return [(saved := recurse()[0]) for index in range(0)]

#--- conditional_list_rebind
def bad(flag: bool) -> None:
    values = ["a"]
    items = [b"b"]
    if flag:
        values = items  # error: expected list[str], got list[bytes]

#--- invalid_alias_initializer
values = {1} ^ {2}
type Count = int
type Units = Count
units: Units = "three"  # error: [invalid-assignment] Object of type `Literal["three"]` is not assignable to `Units`

#--- invalid_unused_initializer
from fractions import Fraction
def active() -> bool:
    return Fraction(1, 2) < 1
def unused() -> int:
    units: int = "three"  # error: expected int, got str
    return units
print(active())

#--- assert_failure_message
assert True, str(saved := 4)
print(saved)  # error: local may be uninitialized on this path

#--- optional_short_circuit_stale
value: str | None = "ok"
valid = True and (value := None) is None
required: str = value  # error: expected str, got None

#--- optional_loop_stale
value: str | None = "ok"
while len(value) > 0 and (value := None) is None:  # error: `len()` cannot take `None`
    pass

#--- comprehension_backedge_stale
value: str | None = "ok"
values = [(value := None) for index in range(2) if len(value) > 0]  # error: `len()` cannot take `None`

#--- empty_comprehension_binding
values = [(saved := item) for item in range(0)]
print(saved)  # error: local may be uninitialized on this path

#--- rebind_comprehension_target
values = [(item := 1) for item in range(3)]  # error: SyntaxError: assignment expression cannot rebind comprehension iteration variable 'item'

#--- rebind_enclosing_target
values = [[(outer := inner) for inner in range(2)] for outer in range(2)]  # error: SyntaxError: assignment expression cannot rebind comprehension iteration variable 'outer'

#--- comprehension_iterable
values = [item for item in (source := [1, 2])]  # error: SyntaxError: assignment expression cannot be used in a comprehension iterable expression

#--- comprehension_filter_scope
def bad(flag: bool) -> list[int]:
    return [saved for index in range(2) if flag or (saved := index) > 0]  # error: local may be uninitialized on this path

#--- attribute_target
class Item:
    value: int
    def __init__(self) -> None:
        self.value = 1
item = Item()
print((item.value := 2))  # error: SyntaxError: Assignment expression target must be an identifier

#--- conditional_field_rebind
def f(flag: bool):
    text = '4'
    if flag:
        text = int(text)  # error: expected str, got int
    print(text)
f(False)
f(True)

#--- deleted_field_read
def f():
    row = '4'
    del row
    print(row)  # error: local may be uninitialized on this path
f()

#--- conditional_delete
def f(flag: bool):
    row = [1]
    if flag:
        del row  # error: del here requires an uncaptured local in the outermost function body
    print(row)
f(True)

#--- rebound_local_argparse
def f():
    import argparse
    argparse = 7
    parser = argparse.ArgumentParser()  # error: ArgumentParser has no fixed native implementation for these operands
    parser.add_argument("--arg")
    print(parser.parse_args([]).arg)
f()

#--- annotated_set_rebind
def bad() -> None:
    values: set[str] = {"a"}
    values = sorted(values)  # error: expected set[str], got list[str]

#--- annotated_path_rebind
from pathlib import Path
def bad() -> None:
    path: Path = Path('a')
    path = [path.name]  # error: expected pathlib.Path, got list[str]

#--- parameter_list_rebind
def bad(values: list[str]) -> None:
    items = [b"b"]
    values = items  # error: expected list[str], got list[bytes]
