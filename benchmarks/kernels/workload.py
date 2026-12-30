import sys
import time

total = 0


def account(delta: int) -> None:
    global total
    total += delta


def global_counter(seed: int, rounds: int) -> int:
    global total
    total = seed
    for i in range(rounds):
        account(i % 7)
    return total


def long_keys(width: int, rounds: int) -> int:
    prefix = "x" * (width - 1)
    keys = [prefix + str(i) for i in range(8)]
    counts = {key: 0 for key in keys}
    for _ in range(rounds):
        for key in keys:
            counts[key] += 1
    return sum(counts.values())


def frequency(size: int, rounds: int) -> int:
    words = ["word" + str(i % 101) for i in range(size)]
    counts: dict[str, int] = {}
    for _ in range(rounds):
        for word in words:
            counts[word] = counts.get(word, 0) + 1
    total = 0
    for count in counts.values():
        total += count * count
    return total


def frequency_unique(size: int, rounds: int) -> int:
    words = ["東京/" + str(i) for i in range(size)]
    counts: dict[str, int] = {}
    for step in range(rounds):
        delta = 1 + step % 7
        for word in words:
            counts[word] = counts.get(word, 0) + delta
    total = 0
    for count in counts.values():
        total += count * count
    return total


def frequency_fresh(size: int) -> int:
    counts: dict[str, int] = {}
    for i in range(size):
        word = "東京/" + str(i % 4093)
        counts[word] = counts.get(word, 0) + 1
    return sum(count * count for count in counts.values())


def frequency_fresh_split(size: int) -> int:
    counts: dict[str, int] = {}
    for i in range(size):
        word = "東京/" + str(i % 4093)
        previous = counts.get(word, 0)
        counts[word] = previous + 1
    return sum(count * count for count in counts.values())


def populate(size: int) -> int:
    items: dict[int, int] = {}
    for i in range(size):
        items[i] = i
    return sum(items.values())


def populate_comp(size: int) -> int:
    items = {i: i for i in range(size)}
    return sum(items.values())


def populate_temp(size: int) -> int:
    items: dict[int, int] = {}
    for i in range(size):
        key = i
        items[key] = i
    return sum(items.values())


def key_for(i: int) -> int:
    return i


def populate_helper(size: int) -> int:
    items: dict[int, int] = {}
    for i in range(size):
        items[key_for(i)] = i
    return sum(items.values())


def populate_while(size: int) -> int:
    items: dict[int, int] = {}
    i = 0
    while i < size:
        items[i] = i
        i += 1
    return sum(items.values())


def window(size: int, rounds: int) -> int:
    items = {(i ^ 85) - 32768: i for i in range(size)}
    for i in range(rounds):
        old = (i ^ 85) - 32768
        new = ((i + size) ^ 85) - 32768
        items[new] = items.pop(old) + 1
    return sum(items.values())


def churn(size: int, rounds: int) -> int:
    items = {i: i for i in range(size)}
    for i in range(4, size):
        del items[i]
    for i in range(rounds):
        items[i + 4] = items.pop(i) + 1
    return sum(items.values())


def mixed_mutation(size: int, rounds: int) -> int:
    items = {((i * 31) ^ 85) - 65536: i for i in range(size)}
    for i in range(rounds):
        slot = (i * 4325) & (size - 1)
        key = ((slot * 31) ^ 85) - 65536
        if i % 3 == 0:
            items[key] += 1 + (i & 7)
        else:
            items[key] = items.pop(key) + 1
    return sum(value * value for value in items.values())


def sparse_edits(size: int, rounds: int) -> int:
    items = {i: i for i in range(size)}
    for i in range(rounds):
        key = (i * 4325) & (size - 1)
        items[-key - 1] = items.pop(key) + 1
    return sum(items.values())


def histogram(size: int, rounds: int) -> int:
    bins = [0] * size
    indices = [(i * 31) % size for i in range(4093)]
    for _ in range(rounds):
        for index in indices:
            bins[index] += 1
    return sum(position * count for position, count in enumerate(bins, 1))


def indexed(size: int, rounds: int) -> int:
    text = "aé漢🙂" * (size // 4)
    total = 0
    for _ in range(rounds):
        for i in range(size):
            total += ord(text[i])
    return total


def indexed_len(size: int, rounds: int) -> int:
    text = "aé漢🙂" * (size // 4)
    total = 0
    for _ in range(rounds):
        for i in range(len(text)):
            total += ord(text[i])
    return total


def iterated(size: int, rounds: int) -> int:
    text = "aé漢🙂" * (size // 4)
    total = 0
    for _ in range(rounds):
        for char in text:
            total += ord(char)
    return total


def count_indexed(size: int, rounds: int) -> int:
    text = "xé漢🙂" * (size // 4)
    total = 0
    for _ in range(rounds):
        for i in range(len(text)):
            if text[i] == "x":
                total += 1
    return total


def count_iterated(size: int, rounds: int) -> int:
    text = "xé漢🙂" * (size // 4)
    total = 0
    for _ in range(rounds):
        for char in text:
            if char == "x":
                total += 1
    return total


def first_diff(a: str, b: str) -> int:
    n = min(len(a), len(b))
    for i in range(n):
        if a[i] != b[i]:
            return i
    return n


def first_diff_named(a: str, b: str) -> int:
    n = min(len(a), len(b))
    for i in range(n):
        x = a[i]
        y = b[i]
        if x != y:
            return i
    return n


def first_selected_diff(a: str, b: str, selected: list[bool]) -> int:
    n = min(len(a), len(b))
    for i in range(n):
        if selected[i] and a[i] != b[i]:
            return i
    return n


def compare_prefixes(name: str, size: int, rounds: int) -> int:
    total = 0
    if name == "prefix_skipped":
        a, b = "🙂" * size, "界" * size
        selected = [False] * size
        for _ in range(rounds):
            total += first_selected_diff(a, b, selected)
        return total

    if name in ("prefix_direct", "prefix_named"):
        common = "Aé界🙂" * (size // 4)
        a, b = common + "x", common + "y"
    elif name == "prefix_early":
        suffix = "Aé界🙂" * (size // 4)
        a, b = "ax" + suffix, "ay" + suffix
    elif name == "prefix_short":
        path = "src/" * (size // 4)
        a, b = path + "a.py", path + "b.py"
    elif name == "prefix_empty":
        a, b = "", "🙂"
    else:
        raise ValueError(name)

    if name == "prefix_named":
        for _ in range(rounds):
            total += first_diff_named(a, b)
    else:
        for _ in range(rounds):
            total += first_diff(a, b)
    return total


def masked(seed: int, rounds: int) -> int:
    state = seed
    for _ in range(rounds):
        state = (state * 1664525 + 1013904223) & 0xFFFFFFFF
    return state


def masked_commuted(seed: int, rounds: int) -> int:
    state = seed
    for _ in range(rounds):
        state = 0xFFFFFFFF & (1013904223 + 1664525 * state)
    return state


def masked_xor(seed: int, rounds: int) -> int:
    state = seed
    for _ in range(rounds):
        state = ((state * (4 * state + 1) + 1) ^ 0x5A5A5A58) & 0xFFFFFFFFFFFF
    return state


def masked_xor_split(seed: int, rounds: int) -> int:
    state = seed
    for _ in range(rounds):
        factor = 4 * state + 1
        product = state * factor + 1
        state = (product ^ 0x5A5A5A58) & 0xFFFFFFFFFFFF
    return state


name = sys.argv[1]
size = int(sys.argv[2])
rounds = int(sys.argv[3])
start = time.time()
if name == "long_keys":
    result = long_keys(size, rounds)
elif name == "frequency":
    result = frequency(size, rounds)
elif name == "frequency_unique":
    result = frequency_unique(size, rounds)
elif name == "frequency_fresh":
    result = frequency_fresh(size)
elif name == "frequency_fresh_split":
    result = frequency_fresh_split(size)
elif name == "populate":
    result = populate(size)
elif name == "populate_comp":
    result = populate_comp(size)
elif name == "populate_temp":
    result = populate_temp(size)
elif name == "populate_helper":
    result = populate_helper(size)
elif name == "populate_while":
    result = populate_while(size)
elif name == "window":
    result = window(size, rounds)
elif name == "churn":
    result = churn(size, rounds)
elif name == "mixed_mutation":
    result = mixed_mutation(size, rounds)
elif name == "global_counter":
    result = global_counter(size, rounds)
elif name == "sparse_edits":
    result = sparse_edits(size, rounds)
elif name == "histogram":
    result = histogram(size, rounds)
elif name == "indexed":
    result = indexed(size, rounds)
elif name == "indexed_len":
    result = indexed_len(size, rounds)
elif name == "iterated":
    result = iterated(size, rounds)
elif name == "count_indexed":
    result = count_indexed(size, rounds)
elif name == "count_iterated":
    result = count_iterated(size, rounds)
elif name.startswith("prefix_"):
    result = compare_prefixes(name, size, rounds)
elif name == "masked":
    result = masked(size, rounds)
elif name == "masked_commuted":
    result = masked_commuted(size, rounds)
elif name == "masked_xor":
    result = masked_xor(size, rounds)
elif name == "masked_xor_split":
    result = masked_xor_split(size, rounds)
elif name == "startup":
    result = 0
else:
    raise ValueError(name)
elapsed = time.time() - start
print(result)
print(int(elapsed * 1_000_000_000))
if len(sys.argv) > 4:
    with open("/proc/self/status", encoding="utf-8") as status:
        for line in status:
            if line.startswith("VmHWM:"):
                print(line.strip())
                break
