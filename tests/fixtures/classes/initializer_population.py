class Options:
    short: list[str]
    long: list[str]
    prefixes: set[str]
    total: int

    def __init__(self, options: list[str]):
        self.short = []
        self.long = []
        self.prefixes = set()
        for option in options:
            if not option:
                raise ValueError("empty")
            self.prefixes.add(option[0])
            if len(option) == 2:
                self.short.append(option)
            else:
                self.long.append(option)
        self.total = len(self.long) + len(self.short)


def show(options: list[str]) -> None:
    value = Options(options)
    print(value.short, value.long, sorted(value.prefixes), value.total)


show([])
show(["-a", "--name", "+b"])
try:
    show(["-a", ""])
except ValueError as exc:
    print(exc)


class Buffer:
    def __init__(self, count: int):
        self.values = [0]
        for i in range(count):
            self.values.append(i)
        self.size = count


print(Buffer(0).values, Buffer(3).values, Buffer(3).size)
