"""Slice stores preserve identity, evaluate bounds in order and keep a snapshot."""


def destination(values: list[str]) -> list[str]:
    print("receiver")
    return values


def source(values: list[str]) -> list[str]:
    print("source")
    return values


def grow(values: list[str]) -> int:
    print("grow")
    values.append("more")
    return 1


def shrink(values: list[str]) -> int:
    print("shrink")
    values.pop()
    return 1


def stop() -> int:
    print("stop")
    return 2


def step() -> int:
    print("step")
    return 1


def fail() -> int:
    print("fail")
    raise ValueError("bound")


data = ["x", "y", "z"]
alias = data
items = ["a", "b", "c"]
destination(data)[grow(items):stop():step()] = reversed(source(items))
print(data, alias, items)
destination(data)[shrink(items):stop()] = reversed(source(items))
print(data, items)
destination(data)[grow(items):stop()] = source(items)
print(data, items)
try:
    destination(data)[fail():stop():step()] = source(items)
except ValueError as exc:
    print(str(exc))
print(data)
data[1:3] = data
print(alias)
data[::-1] = data
print(alias)
data[2:1] = ["p", "q"]
print(alias)
data[3:] = reversed(data[3:])
print(alias)
data[1:4] = []
print(alias)
data[:] = reversed(data)
print(alias)
try:
    data[1::2] = ["bad"]
except ValueError as exc:
    print(str(exc))
print(alias)
try:
    data[::0] = data
except ValueError as exc:
    print(str(exc))
print(alias)
data[:] = []
print(alias)
data[2:0] = ["back"]
print(data)


def numeric(values: list[int]) -> None:
    values[-10000:2] = [2**80, -(2**80)]
    print(values)
    values[1:2] = values
    print(values)
    values[::2] = values[::2]
    print(values)
    values[2**80:] = [17]
    values[:-(2**80)] = [42]
    print(values)
    values[::-2] = reversed(values[::-2])
    print(values)
    try:
        values[2:2:3] = [1]
    except ValueError as exc:
        print(str(exc))
    print(values)


numbers = [3, 5, 8, 13, 21]
numeric(numbers)
print(numbers)
