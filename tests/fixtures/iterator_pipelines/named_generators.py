import json


def count_major(path: str) -> int:
    with open(path, encoding="utf-8") as stream:
        rows = (json.loads(line) for line in stream)
        matches = (row["severity"] == "major" for row in rows)
        return sum(matches)


def first_major(path: str) -> None:
    with open(path, encoding="utf-8") as stream:
        rows = (json.loads(line) for line in stream)
        found = any(row["severity"] == "major" for row in rows)
        print(found, stream.readline())


def initial() -> int:
    print("start")
    return 7


def ordered(step: int) -> int:
    values = (i for i in range(0, 3, step))
    terms = (5 // (2 - i) for i in values if i > 0)
    return sum(terms, initial())


def live() -> None:
    factor = 1
    terms = (i * factor for i in range(5))
    for term in terms:
        print(term)
        factor += 1
        if factor == 4:
            break


path = "diagnostics.jsonl"
with open(path, "w", encoding="utf-8") as output:
    output.write('{"severity":"minor"}\n{"severity":"major"}\n')
print(count_major(path))
with open(path, "ab") as trailer:
    trailer.write(b"broken\n")
first_major(path)
try:
    print(count_major(path))
except ValueError:
    print("invalid record")

for step in [0, 1, 3]:
    try:
        print(ordered(step))
    except ValueError:
        print("invalid range")
    except ZeroDivisionError:
        print("failed pull")

live()
