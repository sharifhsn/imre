"""Both keyword orders must evaluate their arguments exactly once."""


def values() -> list[str]:
    print("values")
    return ["a", "b"]


def start() -> int:
    print("start")
    return -1


for i, text in enumerate(values(), start=start()):
    print(i, text)
for i, text in enumerate(start=start(), iterable=values()):
    print(i, text)
for i, text in enumerate(iterable=values(), start=start()):
    print(i, text)
for i, text in enumerate(iterable=values()):
    print(i, text)

for i, line in enumerate("1\nx\nx2".split("\n"), start=2):
    if "x" in line:
        print(i, line)
