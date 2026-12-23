# Compare integer bit operations, divmod, list.extend, and str.rstrip with CPython.

#--- negative_right_shift
#: raises ValueError
print("before")
print(1 >> -1)

#--- float_divmod_zero
#: raises ZeroDivisionError
print("before")
pair = divmod(1.0, 0)

#--- bitwise_bool
print(True & False)  # error: expected int, got bool

#--- shift_float
print(1 << 2.0)  # error: expected int, got float

#--- invert_float
print(~1.0)  # error: expected int, got float

#--- divmod_bool
pair = divmod(True, 2)  # error: expected int, got bool

#--- divmod_missing
pair = divmod(1)  # error: divmod has no fixed native implementation for these operands

#--- extend_integer
values = [1]
values.extend(2)  # error: iteration requires a concrete list, dictionary, set, string, bytes, or range

#--- extend_missing
values = [1]
values.extend()  # error: extend: supported list methods are append(value), insert(index, value), extend(iterable), pop(), and clear()

#--- extend_optional
def bad(values: list[int] | None) -> None:
    values.extend([1])  # error: extend has no fixed native implementation for these operands

#--- sorted_optional_key
def key(value: int) -> int | None:
    return value
values = sorted([1], key=key)  # error: sorted keys require int, bool, str, bytes, POSIX paths, or fixed tuples of ordered scalar fields. Float fields are supported only in flat tuples

#--- sorted_reverse_integer
values = sorted([1], reverse=1)  # error: expected bool, got int

#--- sorted_extra_positional
values = sorted([1], None)  # error: sorted requires one positional iterable

#--- list_sort_positional
values = [1]
values.sort(None)  # error: list.sort accepts only keyword arguments

#--- list_sort_float_key
values = [1]
values.sort(key=lambda i: float(i))  # error: sorted keys require int, bool, str, bytes, POSIX paths, or fixed tuples of ordered scalar fields. Float fields are supported only in flat tuples

#--- list_sort_keyword
values = [1]
values.sort(direction=True)  # error: sort accepts key and reverse once each

#--- join_wrong_element
print(",".join([1]))  # error: expected str, got int

#--- replace_wrong_type
print("x".replace("x", 1))  # error: expected str, got int
