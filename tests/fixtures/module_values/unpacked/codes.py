VALID, MAPPED, DEVIATION, IGNORED = b"VMDI"
NAME, SIZE = "table", 3
FIRST, SECOND = "xy"
[RATIO, ENABLED] = 1.5, True


def bounds() -> tuple[int, int]:
    return 10, 20


LOW, HIGH = bounds()
EVENS, ODDS = [2, 4], [1, 3]


def kind(status: int) -> str:
    if status == VALID:
        return "valid"
    if status == MAPPED:
        return "mapped"
    if status == DEVIATION:
        return "deviation"
    if status == IGNORED:
        return "ignored"
    return "other"


def span() -> int:
    return HIGH - LOW


def grow() -> int:
    EVENS.append(EVENS[-1] + 2)
    return len(EVENS) + len(ODDS)
