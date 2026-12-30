def periodic(n: int, end: int) -> None:
    text = "λ🪶z\0" * n
    score = 1 << 85
    i = -1
    try:
        for i in range(end):
            score -= ord(text[i])
    except IndexError:
        print("short")
    print(i, score)


def count(n: int, copies: int) -> int:
    text = n * "zzzz🪶"
    hits = 0
    for _ in range(copies):
        for ch in text:
            if ch == "z":
                hits += 1
    return hits


def change(n: int, replace: bool) -> int:
    text = "Σλ" * n
    if replace:
        text = "z" * n
    total = 0
    for ch in text:
        total += ord(ch)
    return total


def absent(n: int) -> int:
    text = "文💛" * n
    hits = 0
    for i in range(len(text)):
        if text[i] == "!":
            hits += 1
    return hits


for size in [-1, 0, 1, 8, 4097]:
    for bound in [0, 1, size * 4 - 1, size * 4, size * 4 + 1]:
        periodic(size, bound)
    print(count(size, 3), change(size, True), change(size, False), absent(size))
