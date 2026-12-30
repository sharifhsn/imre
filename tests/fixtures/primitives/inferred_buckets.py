def group(text: str) -> None:
    rows = {}
    for line in text.splitlines():
        fields = line.split("|")
        key = fields[0]
        value = int(fields[1])
        entries = rows.setdefault(key, [])
        entries.append((value // 3, value))

    for label, pairs in rows.items():
        for first, second in pairs:
            print(label, first, second)


def direct() -> None:
    result = {}
    result.setdefault("z", []).append(3)
    result.setdefault("a", []).append(1)
    result.setdefault("z", []).append(2)
    print(result["z"], result["a"])


def classify(n: int):
    values = [0.0 for _ in range(n)]
    if n <= 1:
        return values
    for index in range(1, n):
        if index % 2:
            values[index] = -1
        else:
            values[index] = 1
    return values


group("")
group("north|4\n東|-3\nnorth|8\n東|30")
direct()
for length in [0, 1, 2, 11]:
    row = classify(length)
    print(row)
    print(sum(row))
