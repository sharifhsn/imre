class Choice:
    value: int

    def __init__(self, value: int) -> None:
        self.value = value

class Child(Choice):
    def __bool__(self) -> bool:
        return False


def show(x: Choice | str) -> bool:
    return bool(x)
def up(item: Choice) -> bool:
    return show(item)
print(up(Child(1)))
