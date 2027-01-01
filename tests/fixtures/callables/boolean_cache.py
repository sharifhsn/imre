from functools import cache, lru_cache


@lru_cache
def choose(*, warn: bool) -> bool:
    print("compute", warn)
    return not warn


@lru_cache(maxsize=1, typed=True)
def bounded(flag: bool, /) -> int:
    print("bounded", flag)
    return 2 if flag else 1


def main() -> None:
    @cache
    def local(flag: bool) -> str:
        print("local", flag)
        return "yes" if flag else "no"

    for flag in (True, True, False, True, False):
        print(choose(warn=flag), bounded(flag), local(flag))
    print(choose.cache_info().hits, bounded.cache_info().misses, local.cache_info().currsize)
    choose.cache_clear()
    print(choose(warn=True), choose.cache_info().hits)


main()
