from typing import Any


def process(value: Any) -> None:
    it = iter(value)
    for record in it:
        for item in iter(record):
            print(repr(item))
        print("end")


process([[1, 2], [], [10**45]])
process((["one"], (3, None), b"ab"))
