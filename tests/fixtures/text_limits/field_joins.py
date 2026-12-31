# All results would exceed the 128 MiB limit. A conversion failure in
# the last field must be reported before attempting the allocation.
sep = "x" * (16 << 20)
for last in [42, 10**4300]:
    values = [0] * 8 + [last]
    try:
        print(len(sep.join(map(str, values))))
    except (MemoryError, ValueError) as error:
        print(repr(error))

    try:
        print(len(sep.join(str(x) for x in values)))
    except (MemoryError, ValueError) as error:
        print(repr(error))

    try:
        print(len(sep.join(str(x) for x in [sep, sep, sep, sep, last])))
    except (MemoryError, ValueError) as error:
        print(repr(error))
