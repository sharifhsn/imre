class Key:
    def __init__(self) -> None:
        pass

    def __bool__(self) -> bool:
        print("boolean")
        return False


class Decisions:
    def __init__(self) -> None:
        pass

    def __contains__(self, item: str) -> Key:
        print("contains", item)
        return Key()


def first() -> str:
    print("left")
    raise ValueError("before right")


def last() -> Decisions:
    print("right")
    return Decisions()


print("ordinary" in last())
print("inverted" not in last())
try:
    print(first() in last())
except ValueError as error:
    print(str(error))
