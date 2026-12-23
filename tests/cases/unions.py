# Compare closed unions, exact isinstance tests, narrowing, and owned storage with CPython.

#--- numeric_registration
from numbers import Number
Number.register(str)  # error: cannot find `Number` in this scope

#--- none_needs_optional
value: str | bytes = None  # error: expected str | bytes, got None

#--- optional_argument
def accept(value: str | bytes) -> None:
    pass
def bad(value: str | None) -> None:
    accept(value)  # error: expected str | bytes, got str | None

#--- member_needs_guard
def bad(value: str | bytes) -> str:
    return value.decode()  # error: decode has no fixed native implementation for these operands

#--- invariant_lists
texts: list[str] = []
values: list[str | bytes] = texts  # error: expected list[str | bytes], got list[str]

#--- invariant_dicts
texts: dict[str, str] = {}
values: dict[str, str | bytes] = texts  # error: expected dict[str, str | bytes], got dict[str, str]

#--- wrong_list_element
values: list[str | bytes] = [1]  # error: expected str | bytes, got int

#--- invariant_union_list_member
items: list[int] = []
value: str | list[str] = items  # error: expected str | list[str], got list[int]

#--- comparison_wrong_return
def bad(left: str | bytes, right: str | bytes) -> bool:
    if left == right:
        return 'wrong'  # error: expected bool, got str
    return False
print(bad('a', 'a'))

#--- dead_branch_still_checked
def bad(value: bytes) -> None:
    if isinstance(value, str):
        missing()  # error: missing has no fixed native implementation for these operands

#--- parameterized_isinstance
print(isinstance([], list[int]))  # error: isinstance requires supported static classes
