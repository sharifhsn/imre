def measure(**items: int) -> bool:
    items["λ"] = 14
    return items.pop("λ", None) is None


print(measure())
