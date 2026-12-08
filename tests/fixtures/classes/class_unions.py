"""Unions of fixed-layout classes travel as one record pointer."""


class Circle:
    radius: int

    def __init__(self, radius: int) -> None:
        self.radius = radius

    def area(self) -> int:
        return 3 * self.radius * self.radius

    def label(self) -> str:
        return "circle"


class Square:
    side: int

    def __init__(self, side: int) -> None:
        self.side = side

    def area(self) -> int:
        return self.side * self.side

    def label(self) -> str:
        return "square"


class Cube(Square):
    def area(self) -> int:
        return 6 * self.side * self.side

    def label(self) -> str:
        return "cube"


class Tag:
    text: str

    def __init__(self, text: str) -> None:
        self.text = text

    def area(self) -> int:
        return 0

    def label(self) -> str:
        return "tag " + self.text


class Holder:
    item: Circle | Square | None
    extra: Circle | Tag

    def __init__(self, extra: Circle | Tag) -> None:
        self.item = None
        self.extra = extra

    def put(self, item: Circle | Square | None) -> None:
        self.item = item

    def describe(self) -> str:
        item = self.item
        if item is None:
            return "empty/" + self.extra.label()
        return item.label() + "/" + self.extra.label()


def make(kind: int, size: int) -> Circle | Square:
    if kind == 0:
        return Circle(size)
    if kind == 1:
        return Square(size)
    return Cube(size)


def find(kind: int) -> Circle | Square | None:
    if kind < 0 or kind > 2:
        return None
    return make(kind, kind + 2)


def measure(shape: Circle | Square) -> int:
    # Each branch reads the field of the class the test proved.
    if isinstance(shape, Circle):
        return shape.radius
    return shape.side


def classify(shape: Circle | Square | Tag) -> str:
    if isinstance(shape, Tag):
        return "tag:" + shape.text
    if isinstance(shape, Cube):
        return "cube:" + str(shape.side)
    if isinstance(shape, Square):
        return "square:" + str(shape.side)
    return "circle:" + str(shape.radius)


def tests(shape: Circle | Square | Tag) -> str:
    return (
        str(isinstance(shape, Circle))
        + str(isinstance(shape, Square))
        + str(isinstance(shape, Cube))
        + str(isinstance(shape, Tag))
        + str(isinstance(shape, (Circle, Tag)))
    )


def widen(shape: Circle | Square) -> Circle | Square | Tag:
    return shape


def narrow(candidate: Circle | Square | None) -> str:
    if candidate is None:
        return "nothing"
    if isinstance(candidate, Square):
        return "square side " + str(candidate.side) + " area " + str(candidate.area())
    return "circle radius " + str(candidate.radius) + " area " + str(candidate.area())


def total(shapes: list[Circle | Square]) -> int:
    result = 0
    for shape in shapes:
        result += shape.area()
    return result


shapes: list[Circle | Square] = []
for index in range(9):
    shapes.append(make(index % 3, index + 1))
print(total(shapes), len(shapes))
for shape in shapes:
    print(shape.label(), shape.area(), measure(shape), classify(shape), tests(shape), classify(widen(shape)))
print(classify(Tag("note")), tests(Tag("note")))

first = shapes[0]
second = shapes[1]
print(first.label(), second.label(), first is shapes[0], first is second)
shapes[0] = Square(40)
print(shapes[0].label(), shapes[0].area(), first.label())

for kind in range(-1, 4):
    print(kind, narrow(find(kind)))

holder = Holder(Tag("spare"))
print(holder.describe())
holder.put(Cube(2))
print(holder.describe())
holder.put(Circle(5))
print(holder.describe())
held = holder.item
if held is not None:
    print(held.area(), held.label())
holder.extra = Circle(7)
print(holder.describe(), holder.extra.area())
holder.put(None)
print(holder.describe())

choice: Circle | Square = Circle(1)
print(choice.label())
choice = Square(3)
print(choice.label(), choice.area())

pairs: dict[str, Circle | Square] = {"a": Circle(2), "b": Cube(3)}
for key in sorted(pairs):
    print(key, pairs[key].label(), pairs[key].area())

checksum = 0
for index in range(3000):
    shape = shapes[index % 9]
    checksum += shape.area()
    if isinstance(shape, Circle):
        checksum += shape.radius
    else:
        checksum -= shape.side
print(checksum)
