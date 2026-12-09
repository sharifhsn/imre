# Reads of fields that `__init__` may leave unset, through receivers that are not a
# plain class value: a union of classes, a narrowed optional, a field of another
# object, and a subclass whose base also has unset fields.


class Wire:
    label: str
    length: int
    gauge: float

    def __init__(self, label: str, length: int = 0) -> None:
        self.label = label
        if length > 0:
            self.length = length


class Cable(Wire):
    cores: int
    shield: str

    def __init__(self, label: str, length: int = 0, cores: int = 0) -> None:
        super().__init__(label, length)
        if cores > 0:
            self.cores = cores
        if cores > 2:
            self.shield = "foil"


class Trunk(Cable):
    duct: int

    def __init__(self, label: str, length: int = 0, cores: int = 0, duct: int = 0) -> None:
        super().__init__(label, length, cores)
        if duct > 0:
            self.duct = duct


class Plug:
    label: str
    pins: int

    def __init__(self, label: str, pins: int = 0) -> None:
        self.label = label
        if pins > 0:
            self.pins = pins


class Socket:
    plug: Plug | None
    wire: Wire

    def __init__(self, plug: Plug | None, wire: Wire | None) -> None:
        self.plug = plug
        if wire is not None:
            self.wire = wire


def size(part: Wire | Plug) -> int:
    if isinstance(part, Wire):
        return part.length
    return part.pins


def shown(part: Wire | Plug) -> str:
    try:
        return part.label + "=" + str(size(part))
    except AttributeError as error:
        return part.label + ": " + str(error)


def pins_of(plug: Plug | None) -> int:
    if plug is None:
        return -1
    return plug.pins


def pins_or(plug: Plug | None, fallback: int) -> int:
    if plug is not None and hasattr(plug, "pins"):
        return plug.pins
    return fallback


def lengths(wires: list[Wire]) -> list[str]:
    result: list[str] = []
    for wire in wires:
        try:
            result.append(str(wire.length))
        except AttributeError as error:
            result.append(str(error))
    return result


def describe(cable: Cable) -> str:
    parts: list[str] = [cable.label]
    parts.append("length+" if hasattr(cable, "length") else "length-")
    parts.append("gauge+" if hasattr(cable, "gauge") else "gauge-")
    parts.append("cores+" if hasattr(cable, "cores") else "cores-")
    parts.append("shield+" if hasattr(cable, "shield") else "shield-")
    return " ".join(parts)


def bind_then_test() -> list[bool]:
    wire = Wire("local")
    before = hasattr(wire, "length")
    wire.length = 3
    after = hasattr(wire, "length")
    gauge = hasattr(wire, "gauge")
    wire.gauge = 0.5
    return [before, after, gauge, hasattr(wire, "gauge"), before or after, not gauge]


def count_bound(wire: Wire) -> int:
    return int(hasattr(wire, "length")) + int(hasattr(wire, "gauge")) + int(hasattr(wire, "label"))


# A union of unrelated classes: each arm reads its own field.
parts: list[Wire | Plug] = [Wire("w0"), Wire("w5", 5), Plug("p0"), Plug("p3", 3), Cable("c7", 7, 2)]
for part in parts:
    print(shown(part))

# A narrowed optional.
print(pins_of(None), pins_of(Plug("three", 3)), pins_or(None, 9), pins_or(Plug("bare"), 9), pins_or(Plug("two", 2), 9))
try:
    print(pins_of(Plug("bare")))
except AttributeError as error:
    print("AttributeError:", error)

# A base-typed list holding subclasses.
print(lengths([Wire("a"), Cable("b", 2), Trunk("c"), Trunk("d", 4, 4, 1)]))

# A subclass whose base has unset fields of its own: every field keeps its own state.
for cable in [Cable("plain"), Cable("long", 9), Cable("pair", 0, 2), Cable("quad", 1, 4)]:
    print(describe(cable))
trunk = Trunk("t", 0, 3, 0)
print(describe(trunk), hasattr(trunk, "duct"))
try:
    print(trunk.cores, trunk.shield, trunk.duct)
except AttributeError as error:
    print("AttributeError:", error)
try:
    print(trunk.length)
except AttributeError as error:
    print("AttributeError:", error)
trunk.duct = 2
trunk.length = 8
print(describe(trunk), trunk.duct, trunk.length, trunk.cores, trunk.shield)

# Setting a subclass field leaves the base's unset fields unset, and the reverse.
deep = Trunk("deep")
deep.duct = 1
print(describe(deep), hasattr(deep, "duct"))
deep.gauge = 1.5
print(describe(deep), deep.gauge, deep.duct)
try:
    print(deep.cores)
except AttributeError as error:
    print("AttributeError:", error)

# hasattr right after a store in the same function, and as a number.
print(bind_then_test())
print(count_bound(Wire("x")), count_bound(Wire("y", 1)), count_bound(deep))

# Through a field of another object, optional and not.
full = Socket(Plug("in", 2), Wire("lead", 6))
empty = Socket(None, None)
half = Socket(Plug("bare"), Cable("stub"))
for socket in [full, empty, half]:
    try:
        plug = socket.plug
        print(plug.pins if plug is not None else -1, socket.wire.length)
    except AttributeError as error:
        print("AttributeError:", error)
print(hasattr(empty, "wire"), hasattr(half, "wire"), hasattr(half.wire, "length"), hasattr(full.wire, "length"))

# A temporary as the receiver, with and without a default.
print(getattr(Wire("tmp", 4), "length"), getattr(Wire("tmp"), "length", -1), getattr(Plug("tmp", 2), "pins", -1))
print(hasattr(Wire("tmp"), "length"), hasattr(Wire("tmp", 1), "length"), hasattr(Cable("tmp"), "label"))
try:
    print(getattr(Plug("tmp"), "pins"))
except AttributeError as error:
    print("AttributeError:", error)
