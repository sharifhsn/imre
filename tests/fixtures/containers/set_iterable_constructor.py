values: set[int] = set([1, 2])
print(type(values) is set, sorted(values))
values.add(3)
print(sorted(values))
