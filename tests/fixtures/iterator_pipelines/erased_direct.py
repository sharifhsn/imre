from typing import Any


def process(value: Any) -> None:
    try:
        it = iter(value)
        for item in it:
            print(repr(item))
        print("end")
    except TypeError as exc:
        print(str(exc))


process("hé🐍")
process("")
process(None)
process(8)
process(True)
process(1.75)
process([2, 3, 5])
process(["abc", "def"])
process(("x", 2, False, None, -3.5, b"hi"))
process(b"\xffa")
process({"first": 3, "last": 7})
