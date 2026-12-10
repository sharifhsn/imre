class Plugin:
    """A base without storage: its subclasses choose their own slots."""

    __slots__ = ()

    def reset(self) -> None:
        raise NotImplementedError

    @property
    def ratio(self) -> float:
        raise NotImplementedError


class Counter(Plugin):
    __slots__ = (
        "_seen",
        "_hits",
        "_last",
    )

    def __init__(self) -> None:
        self._seen: int = 0
        self._hits: int = 0
        self._last: str | None = None

    def feed(self, character: str) -> None:
        self._seen += 1
        if character != self._last and character.isupper():
            self._hits += 1
        self._last = character

    def reset(self) -> None:
        self._seen = 0
        self._hits = 0

    @property
    def ratio(self) -> float:
        if self._seen == 0:
            return 0.0
        return self._hits / self._seen


class Streak(Plugin):
    __slots__ = ("_longest", "_current", "_buffer")
    _buffer: list[str]

    def __init__(self) -> None:
        self._longest = 0
        self._current = 0

    def feed(self, character: str) -> None:
        if character.isdigit():
            self._current += 1
            self._longest = max(self._longest, self._current)
        else:
            self._current = 0

    def reset(self) -> None:
        self._longest = 0
        self._current = 0

    @property
    def ratio(self) -> float:
        return float(self._longest)


class Point:
    __slots__ = ("x", "y")

    def __init__(self, x: int, y: int) -> None:
        self.x = x
        self.y = y


class Point3(Point):
    __slots__ = ("z",)

    def __init__(self, x: int, y: int, z: int) -> None:
        super().__init__(x, y)
        self.z = z

    def total(self) -> int:
        return self.x + self.y + self.z


class Tagged(Point):
    """No slots here, so an instance has a __dict__ and takes other attributes."""

    def __init__(self, x: int, y: int, tag: str) -> None:
        super().__init__(x, y)
        self.tag = tag


class Record:
    def __init__(self, name: str) -> None:
        self.name = name


class Versioned(Record):
    """Slots beneath a class with a __dict__ do not close the instance."""

    __slots__ = ("version",)

    def __init__(self, name: str, version: int) -> None:
        super().__init__(name)
        self.version = version
        self.note = name + "@" + str(version)


class Repeated(Point):
    """Naming a slot of the base again keeps one attribute."""

    __slots__ = ("x", "w")

    def __init__(self, x: int, w: int) -> None:
        super().__init__(x, 0)
        self.w = w
        self.x += w


def drive(plugin: Plugin) -> float:
    try:
        plugin.reset()
    except NotImplementedError:
        return -1.0
    return plugin.ratio


counter = Counter()
for character in "aBBcD":
    counter.feed(character)
print(counter.ratio, counter._seen, counter._last == "D")
print(drive(counter), counter._seen, drive(Plugin()))

streak = Streak()
for character in "a12b345c":
    streak.feed(character)
print(streak.ratio, hasattr(streak, "_longest"), hasattr(streak, "_buffer"))
try:
    print(streak._buffer)
except AttributeError as error:
    print("AttributeError:", error)
streak._buffer = ["kept"]
print(streak._buffer, hasattr(streak, "_buffer"), drive(streak))

point = Point3(1, 2, 3)
print(point.x, point.y, point.z, point.total())
tagged = Tagged(4, 5, "t")
print(tagged.x, tagged.y, tagged.tag)
versioned = Versioned("pkg", 2)
print(versioned.name, versioned.version, versioned.note)
repeated = Repeated(7, 3)
print(repeated.x, repeated.y, repeated.w)
points: list[Point] = [point, tagged, repeated, Point(8, 9)]
print([p.x + p.y for p in points])
