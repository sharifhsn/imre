def measure(**items: int) -> bool:
    return items.pop("count", None) is None


def invoke() -> bool:
    return measure(count=9)


print(measure(), invoke())
