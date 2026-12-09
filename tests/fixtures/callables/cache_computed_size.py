from functools import lru_cache

TABLE: dict[str, int] = {"a": 1, "b": 2}
COUNT: int = len(TABLE)
calls: dict[str, int] = {"size": 0, "every": 0, "never": 0, "maybe": 0, "clamped": 0}


def limit(wanted: int) -> int | None:
    return wanted if wanted > 0 else None


@lru_cache(maxsize=COUNT)
def size(name: str) -> int:
    calls["size"] += 1
    return len(name)


@lru_cache(maxsize=limit(0))
def every(name: str) -> int:
    calls["every"] += 1
    return len(name) * 2


@lru_cache(maxsize=COUNT - 2)
def never(name: str) -> int:
    calls["never"] += 1
    return len(name) * 3


@lru_cache(limit(1), typed=False)
def maybe(name: str | None) -> int:
    calls["maybe"] += 1
    return 0 if name is None else len(name)


@lru_cache(maxsize=-COUNT)
def clamped(value: int) -> int:
    calls["clamped"] += 1
    return value + 1


# The size was read where each function was defined.
COUNT = 40

def show(hits: int, misses: int, currsize: int) -> str:
    return f"hits={hits} misses={misses} currsize={currsize}"


def text(maxsize: int | None) -> str:
    return "None" if maxsize is None else str(maxsize)


print(size("abc"), size("abc"), size("de"), size("abc"), size("f"), size("de"), calls["size"])
info = size.cache_info()
print(show(info.hits, info.misses, info.currsize), text(info.maxsize), size.cache_info().maxsize == 2)
print(size.cache_parameters())
for word in ["a", "bb", "ccc", "a", "bb", "ccc", "dddd"]:
    every(word)
info_every = every.cache_info()
print(calls["every"], show(info_every.hits, info_every.misses, info_every.currsize))
print(text(info_every.maxsize), every.cache_info().maxsize is None)
print(every.cache_parameters())
info_never = never.cache_info()
print(never("x"), never("x"), calls["never"], text(info_never.maxsize), never.cache_info().currsize)
print(never.cache_parameters())
print(maybe("x"), maybe(None), maybe(None), maybe("x"), calls["maybe"])
info_maybe = maybe.cache_info()
print(show(info_maybe.hits, info_maybe.misses, info_maybe.currsize), text(info_maybe.maxsize))
print(clamped(1), clamped(1), calls["clamped"], text(clamped.cache_info().maxsize))
size.cache_clear()
cleared = size.cache_info()
print(show(cleared.hits, cleared.misses, cleared.currsize), text(cleared.maxsize))
print(size("abc"), size("abc"), size("de"), size("f"), size("abc"), calls["size"])
alias = size
print(alias("f"), alias.cache_info().hits)
print(alias.cache_parameters())
