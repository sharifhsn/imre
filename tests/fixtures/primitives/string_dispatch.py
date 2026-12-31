def probe(key: str) -> bool:
    print("probe", repr(key))
    return key == "fallback"


def choose(key: str) -> int:
    if key == "":
        return 0
    elif key == "é":
        return 1
    elif "east" == key:
        return 2
    elif key == "🙂":
        return 3
    elif key == "xy":
        return 4
    elif key == "x\0":
        return 5
    elif key == "é":
        return 6
    elif probe(key):
        return 7
    return -1


for key in ["", "é", "east", "🙂", "xy", "x\0", "e\u0301", "x", "xyzz", "fallback"]:
    print(choose(key))
