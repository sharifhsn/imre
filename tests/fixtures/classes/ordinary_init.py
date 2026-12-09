class Flags:
    kind: str
    ascii: bool
    code: int
    wide: bool

    def __init__(self, character: str) -> None:
        self.kind = "char"
        o = ord(character)
        if o < 128:
            self.ascii = True
            self.code = o
        else:
            self.ascii = False
            self.wide = True

    def describe(self) -> str:
        return f"{self.kind} ascii={self.ascii}"

    def width(self) -> int:
        if self.wide:
            return 2
        return 1


class Marked(Flags):
    mark: str

    def __init__(self, character: str, mark: str) -> None:
        super().__init__(character)
        self.mark = mark

    def summary(self) -> str:
        return f"{self.mark}:{self.code}"


class Cache:
    directory: str
    pattern: str

    def __init__(self, directory: str | None = None, pattern: str = "%s.cache") -> None:
        if directory is None:
            directory = self.default_directory()
        self.directory = directory
        self.pattern = pattern

    def default_directory(self) -> str:
        return "/tmp/cache"


class Table:
    rows: list[int]
    total: int
    label: str

    def __init__(self, values: list[int], label: str) -> None:
        self.rows = []
        self.total = 0
        for value in values:
            self.rows.append(value)
            self.total += value
        try:
            self.label = label[0].upper() + label[1:]
        except IndexError:
            self.label = "?"


class Scanner:
    done: bool
    tokens: list[str]
    indent: int

    def __init__(self, text: str) -> None:
        self.done = False
        self.reset(text)

    def reset(self, text: str) -> None:
        self.tokens = text.split()
        if self.tokens:
            self.indent = len(self.tokens[0])


class Node:
    name: str
    weight: float
    live: bool

    def __init__(self, name: str, weight: float, seen: list["Node"]) -> None:
        seen.append(self)
        if weight < 0:
            raise ValueError("negative weight")
        self.name = name
        self.weight = weight
        self.live = False


class Lazy:
    value: int
    note: str | None

    def __init__(self) -> None:
        pass

    def load(self) -> None:
        self.value = 0
        self.note = None


class Pair:
    left: int
    right: int

    def __init__(self, left: int, right: int | None = None) -> None:
        self.left = left
        if right is None:
            return
        self.right = right

    def total(self) -> int:
        return self.left + self.right


REGISTRY: list[Node] = []

plain = Flags("a")
print(plain.describe(), plain.code, hasattr(plain, "code"), hasattr(plain, "wide"))
try:
    print(plain.wide)
except AttributeError as error:
    print("AttributeError:", error)
try:
    print(plain.width())
except AttributeError as error:
    print("AttributeError:", error)
wide = Flags("é")
print(wide.describe(), wide.wide, wide.width(), hasattr(wide, "code"))
try:
    print(wide.code)
except AttributeError as error:
    print("AttributeError:", error)
wide.code = 233
print(wide.code, hasattr(wide, "code"))

marked = Marked("b", "m")
print(marked.summary(), marked.describe())
other = Marked("ü", "u")
try:
    print(other.summary())
except AttributeError as error:
    print("AttributeError:", error)

print(Cache().directory, Cache("/var", "%s.bin").pattern)

table = Table([3, 4, 5], "sum")
print(table.rows, table.total, table.label, Table([], "").label)

scanner = Scanner("alpha beta")
print(scanner.done, scanner.tokens, scanner.indent)
empty = Scanner("")
try:
    print(empty.indent)
except AttributeError as error:
    print("AttributeError:", error)
print(empty.tokens, hasattr(empty, "indent"))

try:
    Node("bad", -1.0, REGISTRY)
except ValueError as error:
    print("ValueError:", error)
partial = REGISTRY[0]
print(hasattr(partial, "name"), hasattr(partial, "weight"), hasattr(partial, "live"))
try:
    print(partial.name)
except AttributeError as error:
    print("AttributeError:", error)
try:
    print(partial.weight)
except AttributeError as error:
    print("AttributeError:", error)
good = Node("ok", 0.0, REGISTRY)
print(len(REGISTRY), good.name, good.weight, good.live, hasattr(good, "weight"), hasattr(good, "live"))
partial.name = "late"
print(partial.name, hasattr(partial, "name"))

lazy = Lazy()
print(hasattr(lazy, "value"), hasattr(lazy, "note"))
try:
    print(lazy.value)
except AttributeError as error:
    print("AttributeError:", error)
lazy.load()
print(lazy.value, lazy.note is None, hasattr(lazy, "value"), hasattr(lazy, "note"))

print(Pair(1, 2).total())
half = Pair(1)
try:
    print(half.total())
except AttributeError as error:
    print("AttributeError:", error)
half.right = 5
print(half.total())
