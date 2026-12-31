def visit(text: str, skip: int, stop: int) -> tuple[int, int]:
    score = 0
    index = 41
    for index in range(0, len(text), 1):
        score += ord(text[index])
        if index == skip:
            continue
        score += ord(text[index]) + index
        if index == stop:
            break
    else:
        score -= 19
    return score, index


def replace_source(text: str, replacement: str) -> int:
    score = 0
    for i in range(len(text)):
        if text[i] != replacement[i]:
            score += 1
        score += ord(text[i])
        text = replacement
    return score


def replace_index(text: str) -> int:
    score = 0
    for i in range(0, len(text)):
        score += ord(text[i])
        i = 0
        score += ord(text[i])
    return score


for text in ["", "a", "é界🦊0"]:
    for end in [-1, 2]:
        print(visit(text, 1, end))
    print(replace_source(text, "x" * len(text)))
    print(replace_index(text))


def long_indices(text: str, other: str) -> None:
    score = 0
    for i in range(len(text)):
        forward = text[i]
        alternate = other[(i * 97) % len(other)]
        reverse = text[-1 - i]
        score += (i + 1) * (ord(forward) + 3 * ord(alternate) + 7 * ord(reverse))
    print(len(text), len(other), score)
    saved = text
    for suffix in ["界", "🙂", "aé"]:
        text += suffix
        print(len(saved), saved[-1], len(text), text[-1], text[-len(text)])
    for invalid in [len(text), -len(text) - 1]:
        try:
            print(text[invalid])
        except IndexError as error:
            print(str(error))


# Equal UTF-8 byte lengths, different character counts and boundaries.
long_indices("é🦊a中e\u0301" * 1025, "界中🙂界" * 1025)


def bounded(text: str, bound: int, stop: int, read_until: int) -> None:
    visited: list[int] = []
    score = 0
    try:
        for i in range(bound):
            visited.append(i)
            if i == stop:
                break
            if i < read_until:
                if i % 2 == 0:
                    score += ord(text[i])
                elif "界" == text[i]:
                    score += 1
                char = text[i]
                if char != "a":
                    score += ord(char)
    except IndexError as error:
        print(str(error))
    print(visited, score)


def escaped(text: str, bound: int) -> list[str]:
    chars: list[str] = []
    for i in range(bound):
        char = text[i]
        text = "zé🙂"
        chars.append(char)
        print(ord(char), text[i] == "é")
    return chars


bounded("a界🦊", 2, -1, 2)
bounded("a界🦊", 6, 3, 6)
bounded("a界🦊", 6, -1, 3)
bounded("a界🦊", 6, -1, 6)
bounded("a界", 6, -1, 6)
print(escaped("a界🦊", 3))


def dead_read(flag: bool, size: int) -> None:
    if flag:
        text = "x"
    for i in range(size):
        break
        print(ord(text[i]))


dead_read(False, 0)
dead_read(False, 1)


def repeat_scan(text: str, extra: int) -> tuple[int, int]:
    score = 0
    i = -1
    for step in range(5):
        limit = len(text)
        if step == 4:
            limit += extra
        for i in range(limit):
            if step == 0 and i == 3:
                break
            if (step + i) % 3 == 1:
                continue
            score += ord(text[i]) * (step + 1)
        else:
            score -= step
    return score, i


for text in ["", "ascii" * 64, "a\0é界🦊" * 64]:
    for extra in [-5, 0, 4]:
        try:
            print(repeat_scan(text, extra))
        except IndexError as error:
            print(str(error))


def scalar_prefixes(text: str, seed: int) -> None:
    total = seed
    hits = seed
    i = -1
    for turn in range(3):
        # Stream, read a decoded prefix, then exhaust the cursor before the range.
        limit = len(text)
        if turn == 1:
            limit -= 3
        if turn == 2:
            limit += 1
        try:
            for i in range(limit):
                total -= ord(text[i])
            else:
                total += turn
        except IndexError as error:
            print(str(error), i, total)
        print(i, total)
        for i in range(len(text)):
            if "界" == text[i]:
                hits += 1
        print(hits)


scalar_prefixes("", 1)
scalar_prefixes("🦊界", 0)
scalar_prefixes("🦊A界\0é" * 1639, -(1 << 62))
scalar_prefixes("界" * 4096, (1 << 62) - 1)


def direct_prefixes(text: str) -> None:
    ch = "?z"[1]
    total = 0
    for turn in range(2):
        for ch in text:
            total += ord(ch)
        else:
            print(turn, ord(ch), total)


direct_prefixes("")
direct_prefixes("é\0界🦊" * 1025)


def compare_prefix(left: str, right: str) -> None:
    n = min(len(left), len(right))
    i = -1
    for _ in range(2):
        try:
            for i in range(n):
                if left[i] != right[i]:
                    print("different", i)
                    break
            else:
                print("matched prefix", i)
        except IndexError as error:
            print(str(error), i)
        n += 1  # The second scan can overrun the shorter string.


prefix = "e\u0301é\0界🦊" * 1025
compare_prefix(prefix, prefix)
compare_prefix(prefix + "x", prefix + "y")
compare_prefix("", "x")


def ordered(left: str, middle: str, right: str) -> None:
    n = min(len(left), len(middle))
    try:
        for i in range(n):
            if left[i] > middle[i]:
                continue
            print(i, "é" <= middle[i] <= right[i] > left[i])
    except IndexError as error:
        print(str(error))


# Skip right[0], read right[1], then either skip or require the missing right[2].
ordered("🦊éa", "a界a", "\0🦊")
ordered("🦊éa", "a界界", "\0🦊")
limits = "\0\ud7ff\ue000"
ordered(limits, limits, "\0\ue000\U0010ffff")


def stale_lengths(left: str, right: str) -> None:
    n = min(len(left), len(right))
    left = left.rstrip()
    try:
        right = right.rstrip()
        for i in range(n):
            same = left[i] == right[i]
            print(same)
    except IndexError as error:
        print(str(error))


stale_lengths("é界 ", "é界🦊")
stale_lengths("é界🦊", "é界 ")
