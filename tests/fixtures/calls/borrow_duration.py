def show(first: str, second: str) -> str:
    return first + " / " + second


def assign_first(prefix: str) -> str:
    word = prefix + " before"
    return show((word := prefix + " after"), word)


def assign_last(prefix: str) -> str:
    word = prefix + " before"
    return show(word, (word := prefix + " after"))


print(assign_first("item"), assign_last("item"))
