from enum import Enum


class Marker(Enum):
    MISSING = "missing"


rows: list[str | tuple[str | Marker, ...] | Marker] = ["x", Marker.MISSING, "z"]
group: list[str | Marker] = ["a", Marker.MISSING, "b"]
rows.append(tuple(group))
rows[1:] = reversed(rows[1:])
print(rows)
rows[::-1] = rows
print(rows)
rows[1:2] = rows[:]
print(rows)

a = [1, 2]
b = [3, 4]
lists = [a, b]
lists[1:2] = lists
a.append(7)
print(lists)
lists[::-1] = lists
b.append(8)
print(lists)
