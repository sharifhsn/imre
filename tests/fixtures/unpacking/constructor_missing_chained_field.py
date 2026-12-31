class Item:
    first: int
    second: int
    third: int
    def __init__(self) -> None:
        self.first = self.second = 1
item = Item()
print(item.first, item.second)
try:
    print(item.third)
except AttributeError as error:
    print(str(error))
