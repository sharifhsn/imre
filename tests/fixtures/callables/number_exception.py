def show(items: list[str], query: str) -> None:
    try:
        position: float = items.index(query)
    except ValueError:
        position = float("inf")
    print(isinstance(position, int), isinstance(position, float), position)


for k in ["a", "b", "missing"]:
    show(["b", "a", "b"], k)
