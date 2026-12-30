def process(items: list[str]) -> None:
    row = tuple(map(int, items))
    print(row)
    print(tuple(map(str, row)))
    print(tuple(map(ord, ["a", "猫"])))


process(["1", "-2", "35"])
process([])
