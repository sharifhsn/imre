# Compare chained assignment, sequence unpacking, and container expansion with CPython.

#--- tuple_alias_resize
def change(xs: list[int]) -> int:
    xs.append(2)
    return 7
def bad(xs: list[int]) -> tuple[int]:
    if len(xs) != 1:
        raise ValueError('length')
    xs[0] = change(xs)
    return tuple(xs)  # error: expected tuple[int], got tuple[int, ...]

#--- chain_conflicting_empty_contexts
numbers: list[int] = []
texts: list[str] = []
numbers = texts = []  # error: expected list[str], got list[int]

#--- unpack_nonsequence
first, second = 12  # error: unpacking requires a fixed tuple, list, string, or bytes value

#--- fixed_tuple_wrong_arity
first, second = (1, 2, 3)  # error: unpacking target has the wrong number of fields

#--- heterogeneous_tuple_rest
first, *rest = (1, 2, "wrong")  # error: starred unpacking requires one concrete remainder element type

#--- multiple_starred_targets
first, *middle, *last = [1, 2, 3]  # error: an unpacking target may contain only one starred target

#--- bare_starred_target
*rest = [1, 2]  # error: unsupported assignment target

#--- optional_element_needs_guard
def bad(values: list[int | None]) -> int:
    first, = values
    return first  # error: expected int, got int | None

#--- chain_rhs_may_fail_before_binding
def fail() -> int:
    raise ValueError("rhs")
def bad() -> None:
    try:
        first = second = fail()
    except ValueError:
        print(first)  # error: local may be uninitialized on this path

#--- starred_comprehension_target_is_private
values = [first for first, *rest in [[1, 2]]]
print(rest)  # error: cannot find `rest` in this scope

#--- set_expansion_bool_element
values = {*[True]}  # error: set elements must be int, str, bytes, Path, or immutable scalar tuples

#--- dictionary_expansion_nonmapping
values = {**[("a", 1)]}  # error: dictionary expansion requires a concrete dictionary

#--- constructor_duplicate_chained_field
class Item:
    value: int
    def __init__(self) -> None:
        self.value = self.value = 1  # error: field "value" is initialized more than once

#--- constructor_missing_chained_field
class Item:
    first: int
    second: int
    third: int
    def __init__(self) -> None:  # error: __init__ does not initialize fields: third
        self.first = self.second = 1

#--- constructor_undeclared_starred_field
class Item:
    first: int
    def __init__(self, values: list[int]) -> None:
        self.first, *self.rest = values  # error: field "rest" is not declared in the class
