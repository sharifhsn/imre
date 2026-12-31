from collections import deque


def snapshot(values: deque[str]) -> tuple[str, ...]:
    return tuple(values)


def make() -> deque[int]:
    print("constructed")
    return deque([10, 20, 30], maxlen=2)


letters = deque(["a", "b"])
saved = snapshot(letters)
letters.appendleft("x")
print(saved, tuple(letters))
letters.clear()
print(saved, tuple(letters))
print(tuple(make()))
a = [2, 3]
groups = deque([a])
nested = tuple(groups)
groups.clear()
a.append(4)
print(nested)
