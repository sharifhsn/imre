def run(index: int, missing: bool) -> None:
    value: float = index
    if missing:
        value = float("inf")
    print(isinstance(value, int), isinstance(value, float), value)


for index in [0, -7, 2**53 + 1, 10**350]:
    run(index, False)
    run(index, True)
