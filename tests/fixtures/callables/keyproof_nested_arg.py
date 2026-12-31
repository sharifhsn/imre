def measure(**items: int) -> bool:
    def test(**items: int) -> bool:
        return items.get("count") is None
    return test(count=42)


print(measure())
