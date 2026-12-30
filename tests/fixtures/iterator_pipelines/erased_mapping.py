from typing import Any


def consume(value: Any, m: dict[str, int]) -> None:
    it = iter(value)
    print(next(it))
    m["more"] = 3
    try:
        print(next(it))
    except RuntimeError as exc:
        print(str(exc))


data = {"alpha": 0, "beta": 2}
consume(data, data)
