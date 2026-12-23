# Compare conditional expressions and concrete sequence access with CPython.

#--- unused_conditional_recursion
#: compiles
import helper
print(1)
#+++ helper.py
def recursive(value: int) -> int:
    return value if True else recursive(value)

#--- conditional_int_string
print(1 if True else "wrong")  # error: conditional result storage has no fixed native implementation for these operands

#--- slice_optional_bool
def bad(step: bool | None) -> str:
    return "abc"[::step]  # error: expected int, got bool | None

#--- tuple_slice_dynamic_bound
def cut(stop: int) -> None:
    print((1, "two")[:stop])  # error: fixed tuple slice bounds must be integer literals

#--- heterogeneous_tuple_index_out_of_bounds
values = (1, "two")
print(values[2])  # error: tuple index is out of bounds

#--- slice_existing_type_change
original: list[int] = [1]
values: list[int | None] = original[:]  # error: expected list[int | None], got list[int]

#--- slice_dictionary
values = {0: 1}[:]  # error: slicing requires a concrete list, string, or bytes

#--- slice_augmented_assignment
values = [1, 2]
values[:] += [3]  # error: unsupported expression in the Imre subset
