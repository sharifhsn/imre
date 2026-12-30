class Bag:
    size: int

    def __init__(self, size: int) -> None:
        self.size = size

    def __contains__(self, item: int) -> int:
        print("base", item)
        return self.size - item


class Other(Bag):
    def __contains__(self, item: int) -> int:
        print("child", item)
        if item == 8:
            raise ValueError("bad member")
        return item


def check(value: Bag, number: int) -> None:
    print(number in value, number not in value, value.__contains__(number))


check(Bag(3), 3)
check(Bag(3), 5)
check(Other(3), 0)
check(Other(3), 3)
try:
    check(Other(1), 8)
except ValueError as error:
    print(str(error))
