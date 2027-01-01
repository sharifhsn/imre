from collections.abc import Sequence


def materialize(xs: Sequence[str]) -> list[str]:
    values = list(xs)
    values.append("fresh")
    return values


def run() -> None:
    data = ["one", "two"]
    print(materialize(data), data)
    print(materialize(("a", "b")))


run()
