def measure(**items: int) -> bool:
    try:
        items.pop("count")
        return False
    except KeyError:
        return True


print(measure())
