def measure(**items: int) -> bool:
    return items.pop("count", None) is None


def run(**opts: int) -> bool:
    return measure(**opts)


print(measure(), run(count=5))
