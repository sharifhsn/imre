def show(values: dict[int, int] | None) -> None:
    print(values[1])
show({1: 4})
try:
    show(None)
except TypeError as exc:
    print(str(exc))
