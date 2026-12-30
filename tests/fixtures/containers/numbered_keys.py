def label(prefix: str, index: int) -> str:
    if index < 10:
        return prefix + "00" + str(index)
    if index < 100:
        return prefix + "0" + str(index)
    return prefix + str(index)


def read(keys: dict[str, int], prefix: str) -> None:
    total = 0
    for i in range(1030):
        total += keys.get(label(prefix, i), -i)
    print(len(keys), total)
    for suffix in [
        "",
        "0",
        "00",
        "000",
        "0000",
        "01",
        "001",
        "０01",
        "099",
        "100",
        "0100",
        "1000",
    ]:
        key = prefix + suffix
        print(key in keys, keys.get(key, -1))
    order = 0
    for key, value in keys.items():
        order = (order * 17 + len(key) + value) % 999983
    print(order)


def exercise(prefix: str) -> None:
    keys: dict[str, int] = {}
    for i in range(1025):
        keys[label(prefix, i)] = 3 * i
    alias = keys
    alias[label(prefix, 99)] = 10**31
    read(keys, prefix)
    del alias[label(prefix, 1)]
    read(keys, prefix)
    for i in range(120, 980):
        del alias[label(prefix, i)]
    read(keys, prefix)
    keys[label(prefix, 1)] = 7
    keys[prefix + "0010"] = 99
    keys[prefix + "0"] = 41
    read(alias, prefix)
    print(alias.popitem())
    read(keys, prefix)


exercise("q")
exercise("μ\x00/")
exercise("long-prefix+")


def scattered(offset: int, step: int) -> None:
    keys: dict[str, int] = {}
    for i in range(256):
        index = offset + i * step % 257
        keys[str(index)] = index
    for i in range(1, 200, 5):
        key = str(offset + i * step % 257)
        del keys[key]
        keys[key] = i * 17
        keys[key] += offset
    print(list(keys.items())[:4])
    print(sum(keys.get(str(i + offset), 0) for i in range(-1, 260)))
    print(keys.get("01", -1), keys.get("001", -1), keys.get("1", -1))
    keys["000"] = 123
    print(keys.get("0", -1), keys.get("000", -1), len(keys))


scattered(1, 1)
scattered(0, 3)
scattered(991000000, 1)
scattered(10**50, 9)
