def measure(use: bool, **items: int) -> bool:
    if use:
        items["count"] = 7
    return items.pop("count", None) is None


print(measure(True), measure(False))
