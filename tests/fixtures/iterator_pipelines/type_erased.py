from typing import Any


def run(value: Any) -> None:
    cls = type(value)
    print(cls, cls.__name__, cls is int, cls is str, cls is bool)


run("hi")
run(1)
run(False)
run(None)
run(1.25)
run(b"a")
run([7, 8])
run((8, "hello"))
run({"one": 1})
