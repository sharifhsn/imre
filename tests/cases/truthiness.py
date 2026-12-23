# Compare concrete truth tests and operand-returning Boolean expressions with CPython.

#--- selected_and_failure
#: raises ValueError
def fail() -> str:
    print("selected")
    raise ValueError("and failure")
print("present" and fail())

#--- truth_operand_failure
#: raises ValueError
def fail() -> str:
    print("operand")
    raise ValueError("truth failure")
if fail():
    print("unreachable")

#--- unrelated_or_result
value = 1 or "text"  # error: and/or result storage has no fixed native implementation for these operands

#--- existing_walrus_slot_stays_exact
existing: list[int] = []
values: list[str] = (existing := []) or ["wrong"]  # error: and/or results require the same concrete type or its optional form

#--- bool_two_arguments
print(bool(1, 2))  # error: bool accepts zero or one positional argument
