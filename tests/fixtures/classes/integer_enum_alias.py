import enum


class Phase(enum.IntEnum):
    zero = 0
    begin = 10
    mark = 2
    alias = 10
    mirror = mark
    fresh = enum.auto()


print(Phase.begin is Phase.alias, Phase.mirror is Phase.mark)
print(Phase.mirror.name, Phase.alias.name, Phase.fresh.value)
print(Phase(10) is Phase.alias)
