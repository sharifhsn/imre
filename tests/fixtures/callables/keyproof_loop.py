def measure(**items: int) -> bool:
    for i in range(3):
        if items.pop("count", None) is None:
            print("empty")
        items["count"] = i
    return items.get("count") is None


print(measure())
