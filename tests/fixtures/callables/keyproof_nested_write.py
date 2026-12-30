def measure(**items: int) -> bool:
    def fill() -> None:
        items["count"] = 1
    fill()
    return items.get("count") is None


print(measure())
