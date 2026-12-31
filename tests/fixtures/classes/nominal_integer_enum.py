from enum import Enum


class Mode(Enum):
    check = 0
    alias = 0
    write = 1


print(Mode.check.name, Mode.check.value, bool(Mode.check))
print(Mode.alias is Mode.check, Mode.write == 1, Mode.check == 0)
print(Mode(1) is Mode.write, Mode(0).name)
