from typing import Any


def run(value: Any) -> None:
    classes = tuple(map(type, value))
    print(len(classes), classes)
    for cls in classes:
        print(cls.__name__, cls is int, cls is str, cls is bool)


run([2, 4, 5])
run(["a", "y"])
run(("s", None, 3.25, 5, False, b"abc"))
run(([], {}, ("a",)))
