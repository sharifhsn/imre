import collections
from collections import defaultdict as groups

numbers = collections.defaultdict(list)
numbers["one"].append(1)
numbers["one"].append(2)
print(numbers["one"], len(numbers), "two" in numbers)


def group(keys: list[int], values: list[str]) -> None:
    labels = groups(list)
    for key, value in zip(keys, values):
        labels[key].append(value)
    print(labels[2], labels[3], labels[4], len(labels))
    labels[4].append("x")
    print(labels[5], labels[4])


group([2, 3, 2], ["a", "b", "c"])
