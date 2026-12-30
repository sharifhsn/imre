def measure(**items: int) -> bool:
    def fill(values: dict[str, int]) -> None:
        values["count"] = 2
    fill(items)
    return items.get("count") is None


print(measure())
