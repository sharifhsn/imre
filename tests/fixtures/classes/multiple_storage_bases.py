# Classes that combine several bases with their own fields. The first base
# gives the layout prefix; the fields of the others follow, and each base's
# methods run on the combined instance.


class Reader:
    buffer: str
    pointer: int

    def __init__(self, stream: str) -> None:
        self.buffer = stream + "\0"
        self.pointer = 0

    def peek(self) -> str:
        return self.buffer[self.pointer]

    def forward(self) -> None:
        self.pointer += 1

    def describe(self) -> str:
        return "reader at " + str(self.pointer)


class Scanner:
    done: bool
    tokens: list[str]

    def __init__(self) -> None:
        self.done = False
        self.tokens = []

    def peek(self) -> str:
        raise NotImplementedError

    def forward(self) -> None:
        raise NotImplementedError

    def scan(self) -> int:
        # Reads through methods that a sibling base provides.
        while self.peek() != "\0":
            self.tokens.append(self.peek())
            self.forward()
        self.done = True
        return len(self.tokens)

    def describe(self) -> str:
        return "scanner with " + str(len(self.tokens))


class Counter:
    count: int

    def __init__(self, start: int) -> None:
        self.count = start

    def bump(self) -> int:
        self.count += 1
        return self.count


class Loader(Reader, Scanner, Counter):
    name: str

    def __init__(self, stream: str, name: str) -> None:
        Reader.__init__(self, stream)
        Scanner.__init__(self)
        Counter.__init__(self, 10)
        self.name = name

    def summary(self) -> str:
        return self.name + ":" + "".join(self.tokens) + ":" + str(self.count)


class Tally(Counter, Reader):
    def __init__(self, stream: str) -> None:
        Counter.__init__(self, len(stream))
        Reader.__init__(self, stream)

    def describe(self) -> str:
        return "tally " + str(self.count) + " at " + str(self.pointer)


class Careful(Loader):
    limit: int

    def __init__(self, stream: str, limit: int) -> None:
        Loader.__init__(self, stream, "careful")
        self.limit = limit

    def forward(self) -> None:
        if self.pointer < self.limit:
            self.pointer += 1
        else:
            self.pointer = len(self.buffer) - 1


def drain(reader: Reader) -> str:
    seen = ""
    while reader.peek() != "\0":
        seen += reader.peek()
        reader.forward()
    return seen


def position(reader: Reader) -> int:
    # A parameter typed by a base admits classes that hold it after other fields.
    if isinstance(reader, Tally):
        return reader.count * 100 + reader.pointer
    return reader.pointer


class Desk:
    scanner: Scanner

    def __init__(self, scanner: Scanner) -> None:
        self.scanner = scanner

    def tokens(self) -> int:
        return len(self.scanner.tokens)


def pick(first: bool) -> Scanner:
    if first:
        return Loader("xy", "picked")
    return Scanner()


# Two bases that extend one shared base: its fields exist once.
class Shape:
    label: str

    def __init__(self, label: str) -> None:
        self.label = label

    def title(self) -> str:
        return "shape " + self.label


class Colored(Shape):
    color: str

    def __init__(self, label: str, color: str) -> None:
        Shape.__init__(self, label)
        self.color = color

    def title(self) -> str:
        return self.color + " " + self.label


class Sized(Shape):
    size: int

    def __init__(self, label: str, size: int) -> None:
        Shape.__init__(self, label)
        self.size = size

    def area(self) -> int:
        return self.size * self.size


class Tile(Colored, Sized):
    def __init__(self, label: str, color: str, size: int) -> None:
        Colored.__init__(self, label, color)
        Sized.__init__(self, label + "!", size)


def show(shape: Shape) -> str:
    return shape.title()


# Several bases without fields next to the storage base.
class Named:
    def greet(self) -> str:
        return "hello " + self.title()

    def title(self) -> str:
        return "nobody"


class Loud:
    def shout(self) -> str:
        return self.title().upper()

    def title(self) -> str:
        return "loud"


class Badge(Shape, Named, Loud):
    pass


loader = Loader("abc", "first")
print(loader.peek(), loader.scan(), loader.done, loader.tokens, loader.pointer)
print(loader.bump(), loader.bump(), loader.count, loader.summary())
print(loader.describe())
print(isinstance(loader, Reader), isinstance(loader, Scanner), isinstance(loader, Counter))

tally = Tally("xyz")
print(tally.bump(), tally.peek(), tally.describe())
tally.forward()
print(tally.describe(), drain(tally), tally.pointer)
print(isinstance(tally, Scanner), isinstance(tally, Reader), isinstance(tally, Counter))

careful = Careful("abcdef", 2)
print(careful.scan(), careful.tokens, careful.summary(), careful.limit)
print(isinstance(careful, Loader), isinstance(careful, Scanner), isinstance(careful, Tally))
print(drain(Careful("pqrs", 1)), drain(Loader("uv", "second")))

plain = Scanner()
print(plain.done, plain.tokens, plain.describe(), isinstance(plain, Loader))
try:
    plain.scan()
except NotImplementedError:
    print("a scanner alone has no reader")

things: list[Loader] = [Loader("a", "one"), Careful("bcd", 5), Loader("", "none")]
for thing in things:
    print(thing.scan(), thing.summary(), isinstance(thing, Careful))

print(position(tally), position(loader), position(Reader("r")), position(careful))
desk = Desk(loader)
print(desk.tokens(), desk.scanner.done, isinstance(desk.scanner, Loader), isinstance(desk.scanner, Reader))
desk.scanner = Scanner()
print(desk.tokens(), desk.scanner.done, isinstance(desk.scanner, Loader))
scanners: list[Scanner] = [pick(True), pick(False), Careful("mno", 9)]
for scanner in scanners:
    if isinstance(scanner, Loader):
        print(scanner.scan(), scanner.name, scanner.describe())
    else:
        print(scanner.done, scanner.describe())

tile = Tile("t", "red", 3)
print(tile.title(), tile.area(), tile.label, tile.color, tile.size, show(tile))
print(show(Colored("c", "blue")), show(Sized("s", 2)), Sized("q", 4).area())
print(isinstance(tile, Shape), isinstance(tile, Colored), isinstance(tile, Sized))
shapes: list[Shape] = [Shape("a"), Colored("b", "green"), Tile("c", "pink", 1)]
for shape in shapes:
    print(show(shape), isinstance(shape, Sized), isinstance(shape, Colored))

badge = Badge("badge")
print(badge.greet(), badge.shout(), badge.title())
print(isinstance(badge, Named), isinstance(badge, Loud), isinstance(badge, Shape))
