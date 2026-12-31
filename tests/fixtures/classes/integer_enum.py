import enum


class Phase(enum.IntEnum):
    zero = 0
    begin = 10
    mark = 2
    alias = 10
    mirror = mark
    fresh = enum.auto()

    def __repr__(this) -> str:
        return f"Phase.{this.name}"

    def between(this) -> bool:
        return Phase.mark < this < Phase.fresh

    def tag(this) -> str:
        if this.between():
            return "in"
        return this.name.upper()


print("numeric")
for x in (Phase.zero, Phase.begin, Phase.mark, Phase.alias, Phase.mirror, Phase.fresh):
    print(x.name, x.value, int(x), str(x), repr(x), bool(x))


print("any")
print(any([Phase.zero]), all([Phase.zero, Phase.mark]))
print(any([Phase.zero, Phase.begin]))


print("mixed")
class Other(enum.IntEnum):
    value_a = 10
    value_b = 2


print(Phase.begin == Other.value_a, Phase.begin is Other.value_a)
print(Phase.mark < Other.value_a, Other.value_b == Phase.mirror)


print("is")
print(Phase.begin == 10, Phase.alias is Phase.begin)
n = int(Phase.begin)
print(Phase.begin is n, n is Phase.alias)


print("false")
def get(x: Phase | None) -> str:
    if x:
        return x.name
    return "off"


print(get(Phase.zero), get(Phase.fresh), get(None))
print(not Phase.zero, bool(Phase.mark), bool(Phase.zero))


print("dict")
lookup = {Phase.begin: "A", Phase.mark: "B", Phase.alias: "C"}
print(len(lookup), lookup[10], lookup[2], lookup[Phase.begin], 11 in lookup)
print(lookup.get(0), lookup.get(Phase.mirror))


print("match")
def check(p: Phase) -> str:
    match p:
        case Phase.mirror:
            return "first"
        case Phase.alias:
            return "second"
        case _:
            return "fallback"


print(check(Phase.zero), check(Phase.mark), check(Phase.begin), check(Phase.fresh))


print("integral")
print(Phase.begin < Phase.fresh, Phase.mark < Phase.begin, Phase.mark < 4 < Phase.fresh)
print(Phase.begin > 9, 2 == Phase.mirror, Phase.zero != 0)


print("iter")
for step in Phase:
    print(step.name, step.value)


print(Phase.begin.tag(), Phase.mark.tag(), Phase.fresh.tag())
