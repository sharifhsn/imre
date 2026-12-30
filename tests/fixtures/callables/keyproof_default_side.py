def measure(**items: int) -> bool:
    def value() -> int:
        print("evaluated")
        return 8
    return items.get("count", value()) == 8


print(measure())
