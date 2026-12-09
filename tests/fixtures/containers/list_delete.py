class Label:
    def __init__(self, text: str) -> None:
        self.text = text


def strip_trailing(labels: list[str]) -> list[str]:
    while labels and not labels[-1]:
        del labels[-1]
    return labels


def drop(values: list[int], index: int) -> str:
    try:
        del values[index]
    except IndexError as error:
        return "IndexError: " + str(error)
    return str(values)


def texts(labels: list[Label]) -> str:
    return ",".join([label.text for label in labels])


numbers = [10, 20, 30, 40, 50, 60, 70, 80]
del numbers[0]
del numbers[-1]
del numbers[2]
print(numbers)
print(drop(numbers, 5), drop(numbers, -6), drop(numbers, 1), numbers)
flag = True
del numbers[flag]
print(numbers)

del numbers[1:3]
print(numbers)
numbers.extend([1, 2, 3, 4, 5, 6, 7])
del numbers[::3]
print(numbers)
del numbers[-2:]
print(numbers)
del numbers[5:1:-2]
print(numbers)
del numbers[10:]
del numbers[2:1]
print(numbers)
del numbers[:]
print(numbers, len(numbers))
numbers.append(9)
print(numbers)

words = ["www", "example", "com", "", ""]
print(strip_trailing(words), len(words))
del words[0]
print(words)
words.extend(["a", "b", "c", "d"])
del words[1:-1:2]
print(words)
kept = words
del words[::-1]
print(kept, words)

low = 1
names = ["a", "b", "c", "d", "e"]
del names[low : low + 2]
print(names)
try:
    del names[::0]
except ValueError as error:
    print("ValueError:", error)
try:
    del names[3]
except IndexError as error:
    print("IndexError:", error)
print(names)

labels = [Label("x"), Label("y"), Label("z"), Label("w")]
first = labels[0]
del labels[0]
print(first.text, texts(labels))
del labels[1:]
print(texts(labels))

pairs = [(1, "one"), (2, "two"), (3, "three")]
del pairs[1]
print(pairs)
rows = [[1, 2, 3], [4, 5, 6]]
del rows[0][1]
del rows[1][:2]
print(rows)
optional: list[str | None] = ["a", None, "b", None]
del optional[1]
del optional[-1:]
print(optional)
floats = [1.5, 2.5, 3.5]
del floats[1]
print(floats)

big = list(range(100))
del big[10:90]
del big[::2]
print(big, sum(big))
