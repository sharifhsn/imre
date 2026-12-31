class Store:
    def __init__(self):
        self.all = [2, 6, 9]

    def choices(self):
        return [x for x in self.all if x >= 5]


class Cursor:
    def __init__(self):
        self.count = 0

    def consume(self, at):
        self.count += 1
        self.items[at] = self.items[-1]
        return self.items.pop()


def check():
    table = Store()
    cursor = Cursor()
    untouched = Cursor()
    copy = table.choices()
    cursor.items = copy
    print(hasattr(cursor, "items"), hasattr(untouched, "items"))
    try:
        print(untouched.items)
    except AttributeError:
        print("absent")
    print(cursor.consume(0), copy, table.all)
    cursor.items = table.choices()
    print(cursor.items, cursor.count, copy)


check()
