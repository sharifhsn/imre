def measure(**items: int) -> bool:
    items.update({"count": 4})
    return items.get("count") is None


print(measure())
