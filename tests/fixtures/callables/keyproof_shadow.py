def measure(**items: int) -> bool:
    def check(items: dict[str, int]) -> bool:
        return items.get("count") is None
    return check({"count": 2})


print(measure())
