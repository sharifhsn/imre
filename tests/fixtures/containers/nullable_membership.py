# A needle that may be None is absent from every container whose elements are never None.

_joiners = frozenset({"L", "D"})
_names = {"alpha", "beta"}
_sizes = {"alpha": 1, "beta": 2}
_codes = {3: "three", 5: "five"}
_order = ["alpha", "gamma"]
_fixed: tuple[str, ...] = ("beta", "delta")

calls: list[str] = []


def joining_type(cp: int) -> str | None:
    calls.append(f"jt{cp}")
    if cp == 1:
        return "L"
    if cp == 2:
        return "T"
    if cp == 3:
        return "D"
    return None


def name(cp: int) -> str | None:
    if cp == 1:
        return "alpha"
    if cp == 2:
        return "beta"
    if cp == 3:
        return "gamma"
    if cp == 4:
        return "delta"
    return None


def code(cp: int) -> int | None:
    if cp % 2:
        return cp
    return None


def names() -> set[str]:
    calls.append("names")
    return _names


def joins(cp: int) -> bool:
    kind = joining_type(cp)
    if kind == "T":
        return False
    if kind in _joiners:
        return True
    return False


def missing(cp: int) -> bool:
    kind = joining_type(cp)
    return kind not in _joiners


def main() -> None:
    for cp in range(5):
        print(cp, joins(cp), missing(cp))
    for cp in range(6):
        key = name(cp)
        print(
            cp,
            key in _names,
            key not in _names,
            key in _sizes,
            key in _order,
            key in _fixed,
            code(cp) in _codes,
            code(cp) not in _codes,
        )
    # Both operands are evaluated once, left to right, even when the needle is None.
    calls.clear()
    print(joining_type(0) in names(), joining_type(1) in names(), name(2) in names())
    print(calls)
    local: set[str] = set()
    for cp in range(6):
        key = name(cp)
        if key not in local and key is not None:
            local.add(key)
    print(sorted(local))


main()
