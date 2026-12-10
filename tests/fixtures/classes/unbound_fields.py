import copy


class Shape:
    name: str
    sides: int
    area: float
    tags: list[str]
    parent: "Shape | None"

    def __init__(self, name: str, sides: int = 0) -> None:
        self.name = name
        if sides > 0:
            self.sides = sides
        if sides > 2:
            self.tags = [name]

    def grow(self) -> None:
        self.sides += 1

    def label(self) -> str:
        return self.name + "/" + str(self.sides)


class Square(Shape):
    edge: float

    def __init__(self, edge: float) -> None:
        super().__init__("square", 4)
        if edge > 0:
            self.edge = edge
            self.area = edge * edge


class Holder:
    shape: Shape
    count: int

    def __init__(self, shape: Shape | None) -> None:
        self.count = 0
        if shape is not None:
            self.shape = shape


def sides_of(shape: Shape) -> int:
    return shape.sides


def area_of(shape: Shape) -> float:
    return shape.area


def total_sides(shapes: list[Shape], limit: int) -> int:
    total = 0
    for index in range(limit):
        total += shapes[index].sides
    return total


def first_tag(shape: Shape, wanted: bool) -> str:
    if wanted:
        return shape.tags[0]
    return "-"


point = Shape("point")
square = Square(2.0)
flat = Square(0.0)
shapes: list[Shape] = [point, square, flat]

# The message names the class of the instance, not the class of the annotation.
for shape in shapes:
    try:
        print(shape.name, sides_of(shape), area_of(shape))
    except AttributeError as error:
        print(shape.name, "AttributeError:", error)

# A read that does not run raises nothing.
print(total_sides(shapes, 0), first_tag(point, False), first_tag(square, True))
try:
    print(total_sides(shapes, 3))
except AttributeError as error:
    print("AttributeError:", error)
try:
    print(first_tag(point, True))
except AttributeError as error:
    print("AttributeError:", error)

# An augmented assignment reads the field first.
try:
    point.grow()
except AttributeError as error:
    print("AttributeError:", error)
print(hasattr(point, "sides"))
point.sides = 0
point.grow()
print(point.label(), hasattr(point, "sides"))

# getattr with and without a default.
print(getattr(point, "area", -1.0), getattr(square, "area", -1.0), getattr(flat, "edge", -1.0))
try:
    print(getattr(point, "area"))
except AttributeError as error:
    print("AttributeError:", error)

# hasattr through another object's field and through a base-typed value.
holder = Holder(flat)
bare = Holder(None)
print(hasattr(holder, "shape"), hasattr(bare, "shape"), hasattr(holder.shape, "edge"), hasattr(holder.shape, "sides"))
print([hasattr(shape, "tags") for shape in shapes], [hasattr(shape, "parent") for shape in shapes])
try:
    print(bare.shape.name)
except AttributeError as error:
    print("AttributeError:", error)

# A copy keeps the bound and unbound fields of the original.
twin = copy.copy(point)
print(hasattr(twin, "sides"), hasattr(twin, "area"), twin.label())
twin.area = 0.5
print(hasattr(twin, "area"), hasattr(point, "area"), twin.area)

# An optional field that was never assigned differs from one assigned None.
print(hasattr(point, "parent"))
point.parent = None
print(hasattr(point, "parent"), point.parent is None)
square.parent = point
print(square.parent is point, square.parent.name if square.parent is not None else "-")
