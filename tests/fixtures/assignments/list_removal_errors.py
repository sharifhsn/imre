def check(values: list[int], position: int) -> None:
    try:
        print(values.pop(position))
    except IndexError as exc:
        print("index", str(exc), values)
    except OverflowError as exc:
        print("overflow", str(exc), values)
    try:
        del values[position]
    except IndexError as exc:
        print("delete", str(exc), values)


huge = 100000000000000000000000000000000000000
for offset in [0, 3, -4, huge, -huge]:
    check([], offset)
    check([4, 5, 6], offset)
words = ["word"]
try:
    words.pop(-2)
except IndexError as exc:
    print(str(exc), words)
try:
    del words[2]
except IndexError as exc:
    print(str(exc), words)
