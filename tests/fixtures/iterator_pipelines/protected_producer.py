"""A generator can suspend under inactive, typed handlers."""
from collections.abc import Iterator


def tokens(rows: list[int], fail: bool) -> Iterator[int]:
    position = 0
    try:
        for item in rows:
            position += 1
            yield position
            yield from [item, -item]
            if fail:
                raise ValueError("input")
    except ValueError as exc:
        print("caught", position, str(exc))
        raise RuntimeError("translated")
    except TypeError:
        print("unexpected")
    else:
        yield 99
    print("finished")


for x in tokens([3, 4], False):
    print(x)
try:
    for x in tokens([7], True):
        print(x)
except RuntimeError as error:
    print(str(error))

for x in tokens([8, 9], True):
    print(x)
    if x == 8:
        break
print("closed")
