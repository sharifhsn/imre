from functools import lru_cache

calls: dict[str, int] = {"related": 0, "label": 0, "choose": 0, "width": 0}


@lru_cache(maxsize=None)
def related(first: str | None, second: str | None) -> bool:
    calls["related"] += 1
    if first is None or second is None:
        return True
    return first[0] == second[0]


@lru_cache(maxsize=None)
def label(name: str | None) -> str:
    calls["label"] += 1
    if name is None:
        return "<none>"
    return name.upper()


@lru_cache(maxsize=4)
def choose(flag: bool, count: int) -> int:
    calls["choose"] += 1
    return count * 2 if flag else count


@lru_cache()
def width(value: int | None) -> int:
    calls["width"] += 1
    return 0 if value is None else value + 1


print(related("alpha", "apple"), related("alpha", None), related(None, None), related(None, "alpha"))
print(related("alpha", "apple"), related("alpha", None), related(None, None), related("beta", "apple"))
print(label(None), label("a"), label(None), label("a"), label(""))
print(choose(True, 3), choose(False, 3), choose(True, 3), choose(False, 3))
print(width(None), width(0), width(None), width(0), width(4))
print(calls["related"], calls["label"], calls["choose"], calls["width"])
print(related.cache_info().hits, related.cache_info().misses, label.cache_info().currsize)
