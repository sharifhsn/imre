from typing import Literal, cast

Names = Literal["alpha", "beta"]
Count = int | None
Words = list[str]


def number() -> int:
    print("once")
    return 44


print(cast(Names, number()) + 2)
print(cast(val="value", typ=Count).upper())
values = [7, 8]
other = cast(Words, val=values)
other[0] = 12
print(other is values, values)
