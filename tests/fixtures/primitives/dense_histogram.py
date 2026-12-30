def histogram(words: list[str], delta: int) -> None:
    counts: dict[str, int] = {}
    for word in words:
        counts[word] = counts.get(word, -1) + delta
    print(len(counts), sum(counts.values()))
    for word in words:
        counts[word] = counts.get(word, -1) + delta
    print(len(counts), sum(counts.values()))
    key = words[321]
    print(key, counts[key], counts.get("absent", 42))
    print(counts.pop(words[159]))
    counts[words[159]] = 3
    print(counts.popitem())
    counts["added"] = 9
    keys = list(counts.keys())
    print(keys[0], keys[-1])
    print(len(counts), sum(counts.values()))


def run(n: int) -> None:
    keys = ["東京/" + str(i) for i in range(n)]
    histogram(keys, 3)
    histogram(keys, -7)
    histogram(keys, 1 << 61)
    keys[159], keys[321] = keys[321], keys[159]
    histogram(keys, 3)
    keys[321] = keys[159]
    histogram(keys, 3)


run(600)


def formatted(n: int, default: int, delta: int) -> None:
    table: dict[str, int] = {}
    for i in range(n):
        field = "λ:" + str(i % 5)
        table[field] = table.get(field, default) + delta
        other = "same contents with a long common prefix/" + str(i % 3)
        previous = table.get(other, default)
        table[other] = previous - delta
    for key, value in table.items():
        print(key, value)


formatted(17, -2, 1)
formatted(21, 2**62 - 2, 1)
formatted(32, -(2**62), -(2**62))
formatted(3, 1 << 75, 1 << 70)
