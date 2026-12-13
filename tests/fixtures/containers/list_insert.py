numbers = [0, 1]
alias = numbers
numbers.insert(-1, 999999999999999999999)
numbers.insert(-99, 2)
numbers.insert(99, 3)
print(alias)
try:
    numbers.insert(2**80, 8)
except OverflowError as exc:
    print(str(exc))
print(numbers)

items = ["a", "b"]
items.insert(1, items[1])
items.insert(-2, "ß")
print(items)
try:
    items.insert(-(2**80), "")
except OverflowError as exc:
    print(str(exc))

nested = [[1], [2]]
nested.insert(0, nested[1])
nested[0].append(3)
print(nested)
